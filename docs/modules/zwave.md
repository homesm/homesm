# The Z-Wave module

Stage: release candidate ([where it stands](../README.md#where-it-stands)).

The module `zwave` connects Z-Wave plugs, switches, dimmers, blinds,
thermostats, locks, sensors and remotes. It is zwsm, a Z-Wave
system manager in Rust, in its module role: a program of its own (`zwsm`,
built with the feature `homesm-module`) that runs the Z-Wave networks in its
process and speaks the [module protocol](../contracts/module-protocol.md)
through HomeSM's module kit. Its source is the zwsm repository
(`src/module/`), which has releases of its own on GitHub;
[`subsystems.lock`](../../subsystems.lock) names the one a HomeSM package
carries ([CI](../development/ci.md#how-a-subsystems-release-reaches-the-lock-file)).

It offers `setup`, `pairing`, `remove`, `interview`, `diagnostics` and
`refresh`, and three set-up flows: `network` ("Add a Z-Wave network", purpose
`network`), `network_settings` ("Change the Z-Wave network") and
`smartstart` ("Add a device with its QR code or DSK"); each network lists the
last two in its `setup`.

## Starting it

```text
zwsm module --endpoint <socket or pipe> --data <folder> [--memory-mib <n>] [--core-uid <uid>]
```

The module listens on the endpoint and the core connects. `--memory-mib`
holds the process to its cap. Log lines go to standard error; `HOMESM_LOG`
set to `debug`, `trace` or `warn` chooses how many. A second process on the
same data folder is refused, and the module stops in order (its networks
store their devices and close their controllers) when the core's pipe on its
standard input closes.

Inside the process run only the Z-Wave networks. No HTTP API, web UI, MQTT
or other connector starts, nothing listens on the network, and nothing is
fetched from the internet: the module opens its controllers' serial ports or
network addresses, and its endpoint.

## Controllers and networks

A controller is a Silicon Labs Z-Wave controller speaking the Z-Wave Serial
API (500, 700 and 800 series: ZWA-2, Zooz ZST39, Aeotec Z-Stick
7, UZB-7 and others), on a serial port (115,200 baud) or served over the
network by an SLZB or other network controller at an address and port.

The module runs several networks at once, each on its own controller: a
building each, for example. `health` lists every network (type `zwave`,
its name as title, its controller as radio, its devices, `pairing`, `backup`
and `control`); a network whose controller holds the home ID of another
running network is stopped with the reason, as two controllers of one network
break it. A network that is set up starts with the module, unless it was
stopped.

A controller that cannot be reached (its port does not open, the connection
ended, it does not answer) makes its network `failed` with the reason, and
its devices `offline` with their values `unavailable`; the module tries again
every 1 to 30 s, and the devices are back once the controller answers. While
a controller is still connecting, its devices stay as they were.

### Stopping and starting a network

The network's page stops, starts and restarts it (`operation.start` with
`network_stop`, `network_start` or `network_restart` and the network as
`options.network`; a module with one network takes it without).

- **A stop** closes the controller's port, so another program (a firmware
  updater, zwave-js-ui) may open it, and ends `done` once it is closed: "The
  Z-Wave network … is stopped and stays stopped until it is started; its
  controller is free." The network is kept stopped in `zwsm.toml`, also when
  the module or the machine starts again.
- **While it is stopped** its devices are `offline` and their values
  `unavailable` (after a restart of the module too, from what is stored of
  them); commands to them and a pairing window on it are refused with 1006;
  it does not make the module degraded. Its devices, keys and SmartStart list
  stay.
- **A start or a restart** ends `done` once the controller is ready ("The
  Z-Wave network … runs; home ID …"), or `failed` with why when the
  controller cannot be reached or is not ready within 60 s; the network is
  then `failed` with the controller's reason and goes on trying. A restart of
  a stopped network starts it, a start of a failed one starts it again, and
  **The Z-Wave controller** in `network_settings` starts a stopped network
  with its new settings.
- **A network already as asked** ends `done` at once ("… was stopped
  already.", "… runs already.").
- **Refused:** 1001 for a network the module does not have; 1004 while
  another stop or start of it runs, or a set-up conversation is changing it,
  and for `operation.cancel` of one (it goes on until it ends).
- **What ran on it:** a pairing window or an interview on a network that
  stops ends `failed`; the interview goes on where it stopped when the network
  starts again.

## Set-up

### `network`: add a Z-Wave network

1. **Looking for Z-Wave controllers** (progress, a few seconds): the module looks at the
   machine's USB ports (each stick is asked who it is: home ID and devices; one another
   program holds is left alone), at SLZB and SMHUB devices on the network (as they report
   their Z-Wave radios; they are not connected to), and on an SMHUB at its own Z-Wave radios.
   Then, as `setup.updated`:
   - **Which Z-Wave controller?** (choice), when it found controllers no network uses: each
     one by its name with its port and what is known of it, and **Another controller**.
     Choosing one sets its network up at once (step 3), named "Z-Wave" (or "Z-Wave 2" and so
     on); **Another controller** leads to the form.
   - Otherwise the form.
2. **The Z-Wave controller** (form): `name` (shown on the network's card),
   `controller` (`192.168.1.20:6638`, `tcp://host:port`, `/dev/ttyUSB0`,
   `COM3`) and `region` (the radio region to set, or the controller's own).
   An address without a port, or settings another network uses, gives an
   `error` step; any answer returns to the form.
3. **Connecting to the controller** (progress): the network is added and
   started; within 40 s its controller answers, and **The network … runs**
   (done, as `setup.updated`) says its home ID and how many devices the
   controller holds already; they appear as devices. A controller that does
   not answer gives an `error` step with the reason, and the network is not
   kept.

### `network_settings`: change a network

Started with the network's id: **change** (the same form, filled in; the
network starts again with it: a controller that moved, a new address, a new
name or region; its devices stay paired), **remove** (after a confirmation:
its devices leave HomeSM; they stay paired to the controller, and its keys
stay stored, so adding the controller again brings them back) or **keep**.

### `smartstart`: add a device with its QR code or DSK

One form: `code`, the text of the device's SmartStart QR code (it starts with
`90`) or its DSK (eight groups of five digits, printed on the device or its
box). The DSK goes on the network's SmartStart list, and the network opens
for two minutes: a SmartStart device joins by itself when it is powered; any
other device is put in its inclusion mode. With its DSK known the device
joins with every security class it asks for (S2 Access Control for a lock).
With several networks and none named, the conversation first asks which.

## Pairing

A pairing window opens on the network `options.network` names, or on the
only one. Z-Wave includes one device at a time, so the module opens the
controller again after each device until the window ends; the window's
outcome says how many devices joined. Nobody can enter a PIN during a
window: a device that asks for S2 Authenticated or Access Control joins with
those only when its DSK was given (`smartstart`), otherwise with S2
Unauthenticated or S0 as it asks, or without security.

## Devices

| Field | From zwsm |
|---|---|
| id | the network's home ID and the node, `e5d245bf-5` |
| identifier | `zwave_node`, `0xe5d245bf:5` |
| maker | the manufacturer's name from its manufacturer ID (`Aeotec Ltd.`) |
| model | the device class (`Binary Power Switch`) |
| model_id | manufacturer, product type and product ID: `0371-0003-00af` |
| versions | software: the firmware version the interview read |
| network | the id of the network it is on |
| kind | see below |
| availability | `online` when it answers or sleeps as it should, `offline` when it does not answer, `unknown` until heard; every device of a network that is not running is `offline` |
| joined_at | when it joined through a pairing window or its code |

No names are sent; the core names devices from maker and model. The module
stores no names, rooms or rights.

### Parts

A part is one endpoint: endpoint 0 is `main`, every other one `ep<number>`
(a two-socket strip has `main` and `ep1`, `ep2`). Each scene key of a
remote or wall controller (Central Scene) is a part of its own,
`button_<number>`. `main` also carries `battery`, `identify` (Indicator) and
`signal`. An endpoint's cooling meter is a part of its own beside it,
`main_cooling` or `ep<number>_cooling`, labelled "Cooling". A part has one
medium: on an endpoint whose meters count more than one of electricity,
gas, water and heat, the gas, the water and the heat are each a part of
their own, `<part>_gas`, `<part>_water` and `<part>_heat`, labelled "Gas",
"Water" and "Heat", with the kind `gas_meter`, `water_meter` or
`heat_meter`; an endpoint of one medium keeps it on its own part. A command
to a meter's part of its own is refused by its capability.

### Declared kind

The device class the device reports decides first, when its part has what
such a device has: a thermostat (`thermostat`), a lock (`lock`), a window
covering or motor control (`blind`), a remote or wall controller
(`remote`), a multilevel sensor with temperature (`climate_sensor`). A
device of another class whose meters are all gas meters, all water meters
or all heating meters is a `gas_meter`, a `water_meter` or a `heat_meter`.
A meter (generic class 0x31) with an electric energy meter that is neither
is a `power_meter`, a meter whose place in the home the core asks about.
Otherwise the core asks the person.

### Capabilities

| Capability | From the device | Conversion |
|---|---|---|
| `onoff` | Binary Switch; a Multilevel Switch without one (on above 0) | none |
| `level` (feature `transition`) | Multilevel Switch, 0 to 99 | 99 is 100 % |
| `window_covering` (`position`) | Multilevel Switch of a window covering or motor | 99 is 100 % open |
| `color` | Color Switch, as `rgb` | `hs` and `xy` are turned into RGB |
| `thermostat` (`setpoint`, `mode`, `action`) | Thermostat Setpoint (heating), Thermostat Mode, Thermostat Operating State | °F to °C; modes off, heat, cool, auto, fan only, dry |
| `lock` (`state`) | Door Lock, Lock | `locked`, `unlocked` |
| `temperature_measurement`, `humidity_measurement`, `illuminance_measurement`, `pressure_measurement`, `co2_measurement`, `pm25_measurement`, `pm10_measurement`, `tvoc_measurement` | Multilevel Sensor | °F to °C, kPa to hPa |
| `power_measurement` (`power`, `voltage`, `current`) | Meter, electric (W, V, A) | see below |
| `energy_meter` (`imported`, `exported`) | Meter, electric (kWh) | kWh to Wh |
| `gas_meter` (`volume`) | Meter, gas (m³, ft³) | to L: 1 m³ is 1,000 L, 1 ft³ 28.316846592 L |
| `water_meter` (`volume`) | Meter, water (m³, ft³, US gallons) | to L: 1 US gallon is 3.785411784 L |
| `heat_meter` (`energy`) | Meter, heating (kWh) | kWh to Wh |
| `reading` (`energy_total`), on the endpoint's cooling part | Meter, cooling (kWh) | kWh to Wh |
| `occupancy`, `contact`, `water_leak`, `smoke`, `carbon_monoxide` | Binary Sensor; Notification (motion, door state, water, smoke, CO) | none |
| `battery` (`level`, `low`) | Battery | none |
| `button` (events `pressed`, `released`, `long_pressed`, `multi_pressed` with `count`) | Central Scene | none |
| `identify` | Indicator (identify) | none |
| `signal` (`strength`) | the last frame's RSSI, at most every 5 minutes | dBm |

### Meters

Every Meter value is read by its meter type, scale and rate type, so an
electric and a heating meter on one endpoint each keep their own value and
heat is never counted as electricity. Electric kWh of rate type import (or
none given) is `energy_meter`'s `imported`, of rate type export its
`exported`; an endpoint that only exports reports `exported` and no
`imported`. Electric W of rate type import is the power as the device gives
it, below zero too; W of rate type export is the power with its sign
turned; an endpoint with both has their difference, import less export,
sent when either changes once both have been heard. Of gas, water, heating
and cooling meters only rate type import (or none given) is read; a cooling
meter's kWh is a reading of its own, never energy. Electric kVAh, kVar,
kVarh, pulse counts and power factor, gas and water pulse counts, and every
value of rate type 3, which the Meter command class reserves and which is
neither import nor export, are not mapped.

### Commands and their outcomes

A command becomes a value write. `confirmed` when the device confirms it
(Supervision) or reports the new state within 3 s; `running` while it
carries out a transition it announced; `sent` when it acknowledged and
reported nothing; `queued` for a sleeping device, sent when it wakes up
(`unknown` if it does not wake before the deadline); `failed` with the
device's reason.

### Removal, interview, diagnostics, refresh

`device.remove` removes a device that does not answer from its controller at
once; a device that answers leaves when its button is pressed: an exclusion
window of two minutes opens for it. An interview reads the device again from
the start. Diagnostics of a device ping it and report its signal, route and
traffic; of a network, how many devices answer, sleep or do not answer, and
the radio noise per channel. `device.refresh` reads a device's values again;
a sleeping device is refused (1002).

## Its data

The data folder holds `zwsm.toml` (the networks: their controllers, names
and regions, written by the set-up conversations) and `zwsm.sqlite` (each
network's keys, its devices as interviewed, its SmartStart list). A backup is
a consistent copy of both, so a restored home keeps its networks, keys and
devices.

## What it was verified with

- **Emulated controllers and devices:** zwsm's tests play the core over the
  module protocol: two networks with their devices, commands and their
  outcomes, button events, pairing, the set-up conversations, a backup, a
  network stopped, started and restarted, a controller that goes away.
- **Two real controllers at once,** each a network of its own: a ZWA-2
  through an SLZB-Ultima3, and a Z-Stick 7 on an SMHUB's USB port. In
  HomeSM the second was set up beside the first, both were shown, pairing was
  opened and closed on each, and one was stopped, started and restarted.
- **Not verified:** a real device included, interviewed or commanded, and S2
  with one ([targets](../targets.md#not-shown-on-real-hardware)).
