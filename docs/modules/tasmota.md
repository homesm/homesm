# The Tasmota module

The module `tasmota` connects ESP8266 and ESP32 devices running Tasmota
firmware: plugs, switches and relay boards, dimmers and colour lights,
energy meters, and the sensors wired to them. It is a role of the HomeSM
executable (`homesm module tasmota`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup` and
`remove`, and two set-up flows: `add` ("Add a Tasmota device") and
`broker` ("Set the MQTT broker").

## Where it belongs

Tasmota is a family of network devices, so by the rules of
[architecture.md, "How many, and where each kind lives"](../architecture.md#how-many-and-where-each-kind-lives)
it is a small integration for the local network, built into HomeSM's program
and run as a process of its own, as Shelly, WLED and ESPHome are. It is a
module of its own rather than a
set of [device descriptions](described.md): a Tasmota device says what it
has (its outputs, its light's channels, its energy meter, every sensor
with its name) in one answer, `Status 0`, and the same firmware runs on
thousands of boards wired in different ways. A description would make the
person say what the device already says; this module reads it and
describes each device as it is. A Tasmota device that someone prefers to
describe by hand still can be, with the built-in Tasmota descriptions of
the described-devices module.

## How it talks to a device

- **HTTP for commands and for reading it whole:** `GET /cm?cmnd=<command>`,
  answered with JSON. When the module starts a device's task and when the
  device is added, it reads `Status 0` (everything the device says about
  itself) and `FullTopic` (how its MQTT topics are built).
- **Its state, by one of two ways:**
  - **Over MQTT,** when the device uses the broker set in this module
    (below): its changes are pushed, and nothing is read on a timer.
  - **Otherwise over HTTP every 30 seconds,** on an exact timer counted
    from the end of the last read: `State` (the outputs, the light, the
    Wi-Fi signal) and, for a device with sensors or an energy meter,
    `Status 10`. A change made at the device (its button, its own timer) is
    seen within 30 seconds; a change made through this module is seen at
    once, as the device answers the command with its new state.
- **Commands** (below) are HTTP requests, one at a time per device.

### Why HTTP every 30 seconds, and MQTT where a broker is set

HomeSM's devices push their changes, and nothing polls where a device can
push. Tasmota's HTTP API
pushes nothing: Tasmota pushes only over MQTT. MQTT is not HomeSM's main
path, though: it needs a broker that the household runs and each device
set to it, and a device that is to work after "add" cannot depend on that.
So:

- **Without a broker the module reads the device over HTTP,** which works
  with every Tasmota device as it comes, on a written interval. 30 seconds
  keeps a switch's state at most half a minute old, and is finer than what
  Tasmota itself sends for its sensors and energy over MQTT (every 5
  minutes unless set otherwise, its `TelePeriod`). Each read is one or two
  requests of a few hundred bytes.
- **With a broker set here that the device also uses,** the device's own
  pushes are taken: every change at once, and no reading on a timer. This
  is the same broker the [described devices](described.md#adding-a-device)
  may use; each module keeps its own setting, as modules keep their own
  data.
- **When the broker cannot be reached,** the devices that use it are read
  over HTTP every 30 seconds again until it is back.

A device uses the broker when its MQTT host (`StatusMQT.MqttHost`) is the
address set in this module, written the same way (for HomeSM's own broker,
this machine's address on the home network), and its topics are
Tasmota's default ones (`FullTopic` `%prefix%/%topic%/`, with the prefixes
`cmnd`, `stat` and `tele`). Its topics are then followed: `tele/<topic>/LWT`
(`Online` and `Offline`, kept by the broker), `tele/<topic>/STATE` (its state,
every `TelePeriod`), `tele/<topic>/SENSOR` (its sensors and energy, every
`TelePeriod`), `stat/<topic>/RESULT` (what changed, whoever changed it) and
`stat/<topic>/POWER`, `POWER1`… (an output switched). The module publishes
nothing to the devices: commands go over HTTP, which answers with the
outcome. On HomeSM's own broker it publishes only its requests for the
devices' accounts ([Adding a device](#adding-a-device)).

## The web password

A device with a web password answers every request without it with 401.
The `add` flow asks for it, and the module sends it with every request as
Tasmota takes it, in the address: `/cm?user=admin&password=<password>&cmnd=…`.
Plain HTTP on the home network carries it readable to anyone who listens
there, as with every Tasmota client. The module keeps it in its file,
readable by the module's user only. A device that refuses it is reported
`offline`, its commands fail with that reason, and the module's health is
`degraded` until it is added again with its password.

## Adding a device

1. `setup.start` with `add` answers a progress step while the module asks
   the network: one mDNS question for `_http._tcp.local` from an ordinary
   port and 3 seconds of listening, as for the other modules. An answer
   counts when its instance name starts with "tasmota", and each one is
   asked `Status 0`. Tasmota's prebuilt firmware leaves mDNS out or off,
   so most devices are added by address.
2. The next step arrives as `setup.updated`: a choice of the devices found
   (their name and address, "protected by a web password", "already
   added") and "Enter an address".
3. "Enter an address" gives a form with the address (an IP address or a
   host name, with `:port` when it is not 80) and an optional web password.
   A found device that is protected gives a form for its password.
4. The module answers with a progress step and reads the device: `Status 0`
   and `FullTopic`. The outcome arrives as `setup.updated`: `done` with the
   device added ("Added Kettle", and whether its changes come through the
   broker or it is read every 30 seconds), a form for the web password when
   it turns out to be protected, or `error` with the reason in plain words
   (no device answered, not a Tasmota device, the password was not
   accepted, a device with nothing this module reads). A device that is
   already added gets its new address and password and is read again.
5. While HomeSM's own broker is the one set and connected, a device that
   does not use it yet, with Tasmota's default topics, first gets the choice
   "Report through HomeSM's MQTT broker?": `yes` or `no`. A device that
   reports to another broker now is told that this broker would no longer
   hear it, and `no` comes first; `no` adds it as in step 4 and leaves its
   MQTT settings as they are.

On `yes` nobody types a password. The module asks [mqttsm](mqttsm.md#accounts-for-devices)
on its control topic for an account named `tasmota-<MAC>` that may publish
only `tele/<topic>/#`, `stat/<topic>/#` and `tasmota/discovery/<MAC>/#` and
subscribe only `cmnd/<topic>/#` and `cmnd/tasmotas/#` (Tasmota's group
topic). It then sets that login in the device with one command,
`Backlog SetOption3 1; MqttHost <this machine's address>; MqttPort <port>;
MqttUser <name>; MqttPassword <password>`, after which the device restarts
once and reports through the broker. The `done` step says so. When a step
fails (the broker does not answer within 5 seconds, the machine has no
address on the home network, the device does not take the command), the
device is added over HTTP, an account already made is removed again, and the
`done` step says why. Removing the device removes its account, while the
broker is connected; the device keeps its MQTT settings.

The `broker` flow starts with a choice when HomeSM's own broker,
[mqttsm](mqttsm.md), is on this machine (the core names its socket with
`--mqtt <socket>`, on Linux and macOS): `home` ("HomeSM's MQTT broker"),
reached on the socket with no password; `other` ("Another broker"), the form
below; or `none` ("No broker"). Without the socket it starts at the form: the
broker's address, port (1883), user name and password. The module connects
and waits for the broker's answer before it saves either; a refused password
or an unreachable broker comes back as the form, or the choice, with the
reason. An empty password keeps the saved one for the same broker and user;
an empty address removes the broker, and every device is read over HTTP
again.

A choice (a device, a broker, `yes` or `no`) is answered with
`{"choice": "<id>"}`, the address form with
`{"address": "192.168.1.50", "password": "…"}`, the password form with
`{"password": "…"}`, the broker form with `{"host": "…", "port": 1883,
"user": "…", "password": "…"}`.

## The device

| Field | From the device |
|---|---|
| id | `tasmota_` and the MAC address: `tasmota_cc50e31bba5c`, the same across restarts and new addresses |
| identifier | `mac`, `cc:50:e3:1b:ba:5c` (`StatusNET.Mac`) |
| model | Tasmota; the model id is the chip (`StatusFWR.Hardware`, such as `ESP8266EX`) |
| versions | software: the firmware's version, `14.2.0` from `14.2.0(release-tasmota)` |
| kind | the kind its parts share: `switch` for relays, `light` for a light, `power_meter` for a meter on its own; left out when they differ or a device has only sensors, and the core asks the person |
| part labels | each output's `FriendlyName`, and the sensor's own name for a sensor; the device's own name (`DeviceName`) labels its one output when that has no name of its own. Tasmota's default names ("Tasmota", "Tasmota2") are no names |

## Parts and capabilities

| What the device has | Part | Capabilities | From |
|---|---|---|---|
| each relay, `POWER` or `POWER1` to `POWER8` | `relay_N`: `switch` | `onoff` | `POWERN` `ON` and `OFF` |
| a light: `Dimmer` in its state, on its last output | `light`: `light` | `onoff`, `level`; with 3 channels or more `color`; with 2 or 5 `color_temperature`, 2,000–6,536 K | its `POWERN`, `Dimmer` %, `HSBColor` (hue and saturation), `CT` in mireds as kelvin |
| an energy meter (`ENERGY`) on a device with one relay and no light (a plug) | on `relay_1` | `power_measurement` (power, voltage, current where reported), `energy_meter` | `Power` W, `Voltage` V, `Current` A, `Total` kWh as watt-hours |
| an energy meter on any other device | `energy`: `power_meter` | the same | the same; a meter's channels (arrays) are added up, the voltage is the first |
| each sensor in `StatusSNS` and `SENSOR` (`AM2301`, `DS18B20-1`, `BME280`, `BH1750`, `MHZ19B`, `SCD30`, `PMS5003`…) | named after it: `am2301`, `ds18b20_1` | what it reports of `temperature_measurement`, `humidity_measurement`, `pressure_measurement`, `illuminance_measurement`, `co2_measurement`, `pm25_measurement`, `pm10_measurement` | `Temperature` (in °F when `TempUnit` says so, as °C), `Humidity`, `Pressure` (in mmHg when `PressureUnit` says so, as hPa), `Illuminance` lx, `CarbonDioxide` ppm, `PM2.5` and `PM10` µg/m³ |
| its Wi-Fi | `device` | `signal`: strength | `Wifi.Signal` dBm |

A reading is sent for each value a message holds, also when it did not
change. Which outputs, sensors and channels a device has is read with
`Status 0` when its task starts: a sensor wired later appears when the
device is added again or the module restarts.

## Commands

| Command | Sent to the device |
|---|---|
| `turn_on`, `turn_off`, `toggle` | `PowerN ON`, `OFF`, `TOGGLE` |
| `set_level` | `Dimmer 0–100` |
| `set_color` | `HSBColor <hue>,<saturation>,<brightness>`, the brightness as it is |
| `set_color_temperature` | `CT <mireds>`, 153–500 |

Every command is checked first against the catalogue and the part: a
command of a capability the part does not have is refused with 1002, an
argument that is missing, unknown or out of range with 1003, and none of
them is sent. A command whose deadline passes while it waits its turn is
not sent.

| State | When |
|---|---|
| `confirmed` | the device's answer or its next report shows the target (on or off; a level within 1 %; a hue within 2° and a saturation within 2 %; a colour temperature within 25 K): "The device reported on." A toggle of an output whose state was not known is confirmed by the next report of that output |
| `failed` | the device does not know the command (`{"Command":"Unknown"}`), refused its web password, or could not be reached, with the reason |
| `sent` | the device answered, but did not report the new state before the deadline |
| `unknown` | no answer before the deadline |

Readings that confirm a command carry its cause, and so do the part's
readings until the command's deadline: Tasmota's messages do not say who
made a change.

## Reachability

A device read over HTTP is `offline` after two failed reads in a row, and
its values `unavailable`; a failed read is tried again after 5 seconds,
then every 30 seconds. A device whose state comes over MQTT follows its
last will: `offline` when the broker says `Offline`, `online` with
`Online` or a state message from it. A device that answers again is read
as usual at the next interval.

## Its file

`devices.json` in the data folder, format 1, written whole through a
temporary file with access for the module's user only (mode 0600), as it
holds passwords: the broker (address, port, user name, password) when one
is set, and for each device its id, MAC address, address, web password and
what it could do when last seen (its outputs and their names, its light's
channels, its meter, its sensors, its MQTT topic and host, whether its
topics are the default ones), so that it is described the same while it
cannot be reached. `backup` copies it. A file that cannot be read leaves
the module without devices, its health `degraded` with the reason, and the
file untouched.

## Health

`ok`, or `degraded` with every problem in the detail: the file, and the
devices that refuse their web password. When a broker is set, the network
`mqtt` is `starting`, `running` or `failed` with the reason, and a failed
broker makes the health `degraded`.

## Limits

| Limit | Value |
|---|---|
| Devices | 100 |
| Outputs per device | 8 |
| Sensors kept per device | 16 |
| Commands waiting for one device's report; HTTP requests waiting their turn | 16; 16, sent one at a time |
| Commands and messages queued for one device's task | 16 |
| An HTTP answer | 16 KiB |
| One HTTP request | 3 s to connect, 6 s in all |
| An MQTT packet; a message passed on | 32 KiB; 16 KiB |
| Messages from the broker waiting for the module | 64; more are dropped |
| Devices found in one search | 64 |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| An address; a web password; a broker's user name and password | 253; 32; 64 and 128 characters |
| Reading a device over HTTP | every 30 s; 5 s after a failure |

## How it is verified

| What | On what |
|---|---|
| `Status 0` of a plug with an energy meter, a board with two relays and three sensors (AM2301, two DS18B20), a bulb with colour and white (5 channels), a dimmer (1 channel), and an ESP32 with a relay, a colour strip, a two-channel meter and BME280, BH1750 and MHZ19B sensors reporting in °F and mmHg read into parts, kinds, labels and readings and checked against the catalogue; commands into Tasmota's commands; states that confirm a level, a colour, a colour temperature and a toggle; the file form round trip | unit tests on fixtures written from the examples and field lists of Tasmota's documentation (`tests/fixtures/`) |
| Commands and passwords encoded into the address; MQTT topics split; the file written for the module's user only; mDNS answers named "tasmota" taken and others passed over | unit tests |
| With HomeSM's own broker set (mqttsm on a socket, its control topic answered as its module role does): a plug added is offered the move, `no` first as it has a broker; on `yes` its account is asked for and set in the plug with one backlog (`SetOption3`, this machine's address, the broker's port, the account's name and its 32-character password); the plug's login publishes and the module hears it; removing the plug removes the account and the login is refused | `tests/e2e.rs`, against the fake plug and mqttsm |
| Control answers reaching the request they name; topics given an account only when plain; the choice ordered by the broker the device has | unit tests |
| The whole module as the core sees it: `hello`, snapshots, `subscribe`; the `add` flow with a missing, a wrong and the right web password; the device read whole; a change made at the device seen by the next timed read; commands confirmed by the answer, a toggle, a command the part does not have refused (1002); the broker set through its flow; the device followed on the broker's topics and no longer read on a timer; an output and an energy reading pushed, the last will taking it offline and back online; commands still over HTTP; the broker gone, the device read over HTTP again and the health `degraded` with the network `mqtt`; a restart that reads the device with its kept password; removal and backup | `tests/e2e.rs`, against a fake Tasmota plug on a local port answering `/cm` with its web password, and a fake MQTT broker |

It has not run against a real Tasmota device: none answered a read-only
mDNS look for `_http._tcp` on the development network, and none is known
to be on it. Not verified: Tasmota's answers beyond its documentation's
examples (other sensors' field names, `Status 0` of firmware older than
version 9), how long a real device takes to answer `Status 0`, and a real
broker.

## What it does not cover

- **Buttons and switch inputs:** Tasmota sends a button's presses only over
  MQTT and only with `SetOption73`; inputs are not parts here.
- **Shutters, fans (Sonoff iFan), Tuya MCU devices, IR, RF and Zigbee
  bridges (Zigbee2Tasmota), cameras, Berry scripts and rules,** a light
  split into two (`SetOption37`) or one light per channel (`SetOption68`),
  the white channel of an RGBW light beside its colour, effects
  (`Scheme`) and transitions (`Fade`, `Speed`).
- **Energy returned to the grid, apparent and reactive power, power factor,
  energy per day,** and a meter's channels each on their own.
- **Topics other than Tasmota's default ones,** MQTT over TLS, and
  devices whose MQTT host is written otherwise than the broker set here
  (such as a host name for an address): those are read over HTTP.
- HTTPS (Tasmota's web server is plain HTTP), firmware updates and the
  device's own settings: the module changes nothing in a device but its
  outputs and light, and its MQTT settings when someone moves it to
  HomeSM's broker.
