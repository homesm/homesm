# The Zigbee module

Stage: release candidate ([where it stands](../README.md#where-it-stands)).

The module `zigbee` connects Zigbee lights, plugs, sensors, buttons, blinds,
thermostats and radiator valves, locks, fans and sirens. It is
zeesm, a Zigbee stack in Rust, in its module role: a program of its
own (`zeesm`, built with the feature `homesm-module`) that runs the Zigbee
application in its process and speaks the
[module protocol](../contracts/module-protocol.md) through HomeSM's module
kit. It is HomeSM's own Zigbee stack; the devices of a Zigbee2MQTT come
through the [MQTT module](mqtt.md#zigbee2mqtt-bridges). Its source is the
zeesm repository (`src/homesm/`), which has releases of its own on GitHub;
[`subsystems.lock`](../../subsystems.lock) names the one a HomeSM package
carries ([CI](../development/ci.md#how-a-subsystems-release-reaches-the-lock-file)).

It offers `setup`, `pairing`, `remove`, `interview`, `diagnostics`,
`refresh` and `firmware`, and eleven set-up conversations:

| Id | Title | `purpose` |
|---|---|---|
| `network` | Set up the Zigbee network | `network` |
| `install_code` | Add a device with an install code | `add` |
| `touchlink` | Find devices nearby by Touchlink | `add` |
| `channel` | Find the best channel | `channel` |
| `radio` | Replace the Zigbee radio | none |
| `groups` | Zigbee groups | none |
| `scenes` | Scenes stored in the lights | none |
| `bindings` | Bind a remote to lights | none |
| `checkup` | Check the Zigbee network | none |
| `map` | Who is connected to whom | none |
| `reconnect` | Reconnect a Zigbee device | `reconnect` |

Each network lists those that apply to it: `install_code`, `touchlink` and
`channel` only where its radio can do them. The steps of `network`,
`install_code` and `reconnect` are below; those of the others are in zeesm's
`docs/homesm-module.md`.

## Starting it

```text
zeesm module --endpoint <socket or pipe> --data <folder> [--memory-mib <n>] [--core-uid <uid>]
```

The module listens on the endpoint and the core connects. `--memory-mib`
holds the process to its cap (`RLIMIT_DATA`; nothing on Windows). Log lines
go to standard error; `HOMESM_LOG` set to `debug`, `trace` or `warn`
chooses how many. A second process on the same data folder is refused.

It stops in order (the network saves its checkpoint) on the core's shutdown
request, on SIGTERM or Ctrl+C, and when the core's end of the pipe on its
standard input closes: the core stopped or died, and the radio and the data
folder are then free for the next module the core starts. With `--service` (a
service manager runs it, with no such pipe) it does not watch the pipe.

Inside the process run only the Zigbee application and its network
management. No HTTP API, web UI, MQTT or other connector starts, nothing
listens on the network, and nothing is fetched from the internet: the
module opens its radios' serial ports or coordinator addresses, and its
endpoint.

## Radios

| Radio | Firmware | Settings |
|---|---|---|
| Texas Instruments CC2652, CC2674 (SLZB-06, SLZB-Ultima, SMHUB) | Z-Stack 3 | `znp` |
| Silicon Labs EFR32 (SLZB-06M, SLZB-Ultima, SMHUB) | EmberZNet with EZSP 13 to 19 | `ezsp` |

A radio is reached on a serial port (115,200 baud unless set otherwise; 9,600
to 2,000,000; optional hardware or software flow control), or over the
network: an SLZB
or other network coordinator by its address and port (6638 unless set
otherwise). A host name is looked up once, when it is entered; the module
keeps the IP address.

## Several networks

The module runs one Zigbee network on each radio set up, as many as there
are radios, at most 16 (zeesm's limit). An SLZB-Ultima3 with its two radios,
or an SMHUB with its two, carries two networks, and each network
coordinator on the home network one more, so that a building beyond one
coordinator's reach has a coordinator where its flats are. Each network has
its own devices, channel, keys and backup. "Set up the Zigbee network" adds
another ("Add another Zigbee network"); the networks already set up keep
running. zeesm's limit of 1,000 devices is for all the networks together.

| | One network | Several |
|---|---|---|
| Its title | "Zigbee network" | "Zigbee network on" and its radio's title, at most 60 characters ("Zigbee network on SMHUB radio 1 (TI CC2652P)"); titles that would be the same are numbered |
| A pairing window | opens on it; `options.network` may name it | opens on the network `options.network` names; without it the request is refused (1003), and HomeSM asks on which. Each network has its own window: a new window replaces the one open on the same network only |
| A conversation started with `network` | acts on it | acts on that network |
| A conversation started without one | acts on it | first asks **Which Zigbee network?**, offering the networks it applies to (each with its radio, channel, devices and state); where it applies to one, it acts on that one |
| A network id the module does not report | refused (-32602, 1003) | refused |
| `health` | the network | every network; the detail names the network it is about |
| Backup | its live checkpoint | a live checkpoint of every running network, then one copy of the data folder with every network |

A network is reported, and counts as set up, once it was made, taken over
or restored, or zeesm knows its coordinator. The radios the networks use are
listed in the radio search as "Used by the Zigbee network …" and are not
offered; typed by hand they are refused.

## Set-up

A choice step is answered with `{"choice": "<id>"}`, a form with its fields.
An `error` step goes back to choosing the radio with any answer.

### `network`: set up the Zigbee network

1. **Choose the Zigbee radio** (a progress step, then a
   choice with a table of four columns: Radio, What it is, Firmware with its
   Zigbee generation, and Result): the module searches for radios, reads the
   firmware of those it found (at most four at a time, each within 30 s;
   **Stop** ends it at once) and lists them, each choice with what it is, its
   port or address and what answered.
   - **Network coordinators** that announce themselves on the home network
     (SLZB, ZigStar, UZG and others), with the chip and firmware from their
     information page.
   - **USB adapters**, by their USB identity.
   - **An SMHUB's own radios**, by name ("SMHUB radio 1", "SMHUB radio 2",
     the add-on radio where one is fitted).
   - Serial radios are asked, without anything being changed on them, for
     the protocol of their chip at its model's speed (115,200 baud unless
     the model says another); the list says what answered ("Zigbee
     coordinator firmware Z-Stack 3.x.0 build 20250321 (2.7.1) at 460800
     baud, hardware flow control: Z-Stack") or that nothing did. The
     console, the Bluetooth chip, a Z-Wave chip and a modem are not listed;
     a port another program holds is listed with that program and not
     opened.
   - An SMHUB's own radios take zeesm's SMHUB preset for their slot: 115,200
     baud and never flow control.
   - Choices: `found:<n>` (a finding), `sweep:<n>` (ask a serial radio that
     did not answer at every speed), `leave:<n>` (leave a serial radio out
     of the searches; at most 16) and `include:<n>` (ask it again), `search`
     (search again), `search_all` (also read the firmware of USB devices of
     unknown kind), `address` (a network coordinator at an address typed in),
     `serial` (a serial port typed in), `network` (a network coordinator
     by hand).
2. **The radio's settings** (form), only where they are not known: for a
   radio set up by hand, one the search's reading did not identify, and
   through the choice `settings` ("Change the radio's settings") on a
   connection problem and on "What should the radio run?". A radio whose
   firmware the reading identified goes straight to step 3 with the
   protocol, speed and flow control that answered. For a serial port
   `port`, `protocol` (every radio driver the module has, named plainly:
   Z-Stack for Texas Instruments radios, EmberZNet for Silicon Labs radios),
   `speed` (or `other_speed`) and `flow_control`; for a network
   coordinator `address`, `port`, `protocol`, filled with what was read or
   tried last.
3. **Connecting to the radio** (progress): the module writes the radio into
   its settings, starts with it and reads, without writing, what the radio
   holds. A problem is a choice step that says what happened in plain words
   ("The radio did not answer" with what to check, the radio busy, the
   settings changed meanwhile), with zeesm's own words at the end, and the
   ways on: `settings`, `again` (try again), `other` (another radio).
4. **What should the radio run?** (choice, as `setup.updated`):
   - `take_over` (only when the radio holds a network): the module takes
     over that network; its devices stay paired as far as the radio holds
     them.
   - `new`: a new network with generated identifiers, without a question of
     its channel. Where the radio can measure while no network runs on it,
     the network takes the quietest channel away from the module's other
     networks; otherwise, or when the measurement fails, a channel away from
     them and between the Wi-Fi channels. A network the radio held is
     erased; every device pairs again.
   - `restore`: a form with a coordinator backup pasted as text (Zigbee2MQTT's
     `coordinator_backup.json` or an Open Coordinator Backup) and the
     statement that the old coordinator is switched off for good; the radio
     receives the network's keys and devices, which stay paired.
5. **Done**, as `setup.updated`, once the network runs. From then on it
   starts with the module.

**A network that was not finished.** A new network the radio did not finish
making (it did not form it, or did not confirm its keys), or a restore that
did not finish, stays unresolved in zeesm and holds that network's settings.
The flow then says so, with the channel, the radio and why, and offers:
`resume` (make it again with the same channel and identifiers, which zeesm
completes with its kept plan and key), `fresh` (start a fresh network on this
radio: the half-made network is dropped without contacting the radio, the
radio is read again, and a new network is made on a blank radio or over the
network that creation left; any other network goes to "What should the radio
run?") or `other` (drop it and choose another radio); for a restore, start
again or another radio. It comes at the start of the flow, before its
settings are reused, when zeesm refuses to read the radio and right after a
creation or restore that did not finish, also after the module started again.

When a network is set up, the flow starts instead with **The Zigbee network
is set up** (with several, **The Zigbee networks are set up**), each
network's channel and radio, then: `add` ("Add another Zigbee network": the
same steps 1 to 5 on a radio no network uses, the other networks staying),
`reach` (the radio moved to another port, or the coordinator has a new
address: the same steps 1 and 2, then the network starts on it; devices stay
paired) or `keep`. `reach` and `restore_checkpoint` concern one network: the
one the flow was started for, the only one, or the one the person chooses
(**Which Zigbee network?**). When the radio holds no
network where the network ran (a new machine, a replaced radio), it is **The
radio holds no network** and offers also `restore_checkpoint`: after the
statement that the old coordinator is off for good, the network's last
checkpoint goes onto the radio (zeesm's `network.recover` with
`source_retired`; a radio with another address or firmware is accepted by
this choice), with its frame counters raised as described under
[Its data](#its-data), and the network starts.

### `install_code`: add a device with an install code

One form: `code` (as printed, or the QR code's text), `ieee` (only when the
code lacks it), `minutes` (1 to 10). The network opens for that one device
for at most 254 seconds. The pairing window operation takes the same as
`options.install_code` and `options.ieee`.

## Devices

| Field | From zeesm |
|---|---|
| id | the IEEE address, `0x` and 16 lower-case hexadecimal digits: `0x000b57fffe8a1c22`, the same across restarts, re-pairing and a move to another machine |
| identifier | `zigbee_ieee`, `00:0b:57:ff:fe:8a:1c:22` |
| maker | the vendor from zeesm's device catalogue (`IKEA`); otherwise the Zigbee manufacturer name |
| model | the product's name from the catalogue ("TRETAKT smart plug"); without one the Zigbee model identifier, then the catalogue's product code |
| model_id | the Zigbee model identifier (`lumi.sensor_wleak.aq1`) |
| suggested_name | the product's name, when the catalogue has one |
| network | the id of the network it is on |
| joined_at, left_at | when it last joined its network; when it left, while it is away |
| firmware | for a device that takes updates ([below](#firmware-updates)) |
| versions | software: the firmware build the interview read |
| kind | see below |
| availability | `online` and `offline` as zeesm tracks them; a device not heard since its network started is `unknown`; every device of a network that is not running, and a device that left, is `offline` |

The core names a new device from its suggested name. The module stores no
names, rooms or rights.

### Parts

A part is one Zigbee endpoint with all its capabilities: the lowest endpoint
that has anything the catalogue covers is `main`, every other one is
`ep<number>` (a two-channel relay has `main` and `ep2`). Each button of a
remote is a part of its own (below). `main` also carries `identify`, when
the device has the Identify cluster, and `signal`.

### Declared kind

A kind is declared only from what the device says it is: the device type
its endpoint reports in the interview, and only when the part has what such
a device has. Tuya devices, which often report a type that is not theirs,
get none. Without one the core asks the person.

| Device type (Home Automation 0x0104; ZLL 0xC05E) | Kind | When the part has |
|---|---|---|
| 0x0100, 0x0101, 0x0102, 0x010C, 0x010D; ZLL 0x0000, 0x0100, 0x0200, 0x0210, 0x0220 | `light` | `onoff` |
| 0x0009, 0x0051, 0x010A, 0x010B; ZLL 0x0010, 0x0110 | `plug` | `onoff` |
| 0x0103, 0x0104 | `switch` | `onoff` or `button` |
| 0x0006, 0x0800, 0x0810, 0x0820, 0x0830 | `remote` | `button` |
| 0x0106 | `light_sensor` | `illuminance_measurement` |
| 0x0107 | `motion_sensor` | `occupancy` |
| 0x0302 (temperature sensor), 0x0305 (pressure sensor) | `climate_sensor` | `temperature_measurement`, `humidity_measurement` or `pressure_measurement` |
| 0x0301 (thermostat; radiator valves report it too) | `thermostat` | `thermostat` or `temperature_measurement` |
| 0x0307 (mini split air conditioner) | `air_conditioner` | `thermostat` |
| 0x0202 (window covering device) | `blind` | `window_covering` |
| 0x000A (door lock) | `lock` | `lock` |
| 0x0403 (IAS warning device) | `siren` | `siren` |
| 0x0402 (IAS zone) of zone type contact, water, motion | `contact_sensor`, `leak_sensor`, `motion_sensor` | `contact`, `water_leak`, `occupancy` |
| 0x0402 (IAS zone) of zone type fire, carbon monoxide | `smoke_sensor` | `smoke` or `carbon_monoxide` |

The device's kind is its `main` part's, or the one kind all its parts
share; a part whose kind differs carries its own.

No Zigbee device type tells a curtain, shutter, garage door or gate from a
blind, a radiator valve from a thermostat, or names a fan, air purifier, air
quality sensor, valve or alarm system: those kinds are never declared, and
the person chooses them.

### Capabilities

| Capability | From zeesm | Conversion |
|---|---|---|
| `onoff` | `zeesm.switch` `on` | none |
| `level` (feature `transition`) | `zeesm.level` `level`, 0 to 254 | 1 is 0 %, 254 is 100 % |
| `color_temperature` | `zeesm.color_temperature` `color_temperature_mired`; limits from the lamp's interviewed range | kelvin = 1,000,000 / mired |
| `color` | `zeesm.color_xy` `color_x`, `color_y` as `xy`; or `zeesm.color_hs` `hue`, `saturation` as `hs` | a lamp with both reports `xy` |
| `window_covering` (features `position`, `tilt` as the device has them) | `zeesm.cover` `position`, `tilt`, `motor_state` (Window Covering); a maker's `position` in %, `motor_state` or `moving` | zeesm already turns the cluster's lift and tilt percentage, which counts closed, into percent open; `moving`: opening (`up`), closing (`down`), stopped (`stop`, `blocked`) |
| `thermostat` (values `setpoint`, `mode`, `action`) | `zeesm.thermostat` (Thermostat): the heating setpoint, or the cooling one on a device without heating, `system_mode`, the running state's heating and cooling bits; a maker's (a Tuya radiator valve's) `current_heating_setpoint` or `occupied_heating_setpoint`, `system_mode`, `running_state` | none (°C); mode `emergency_heating` is `heat`, `precooling` is `cool`, other modes (`sleep`) are not sent; action `heating` when heating, else `cooling` when cooling, else `idle`; limits: the setpoint range zeesm's command takes (5 to 35 °C for the Thermostat cluster, a maker's own range), a maker's modes as options |
| `lock` (value `state`) | `zeesm.lock` `lock_state` (Door Lock) | `locked`, `unlocked`; `not_fully_locked` is `jammed` |
| `fan` (values `speed`, `mode`) | `zeesm.fan` `fan_mode` (Fan Control) | `mode` is the device's word (`off`, `low`, `medium`, `high`, `on`, `auto`, `smart`), its options the limits; `speed` from it: off 0 %, low 33 %, medium 67 %, high and on 100 % |
| `siren` | `zeesm.warning_device` (IAS WD) for its commands; a maker's `alarm` setting | IAS WD reports no state, so its `active` is never sent; a maker's `alarm` (true or `ON`) is `active` |
| `valve` (value `state`) | a maker's `valve_state` or `valve` | `open`; `close` is `closed` |
| `smoke` | an IAS fire zone's alarm; a maker's `smoke` | none |
| `carbon_monoxide` | an IAS carbon monoxide zone's alarm; a maker's `carbon_monoxide` | none |
| `temperature_measurement` | `zeesm.temperature`; a thermostat's `local_temperature`; a maker's `temperature` or `local_temperature` | none (°C) |
| `humidity_measurement` | `zeesm.humidity` | none (%) |
| `pressure_measurement` | `zeesm.pressure` (Pressure Measurement); a maker's `pressure` in hPa | none (hPa) |
| `co2_measurement` | `zeesm.co2` (Carbon Dioxide concentration); a maker's `co2` in ppm | none (ppm) |
| `pm25_measurement` | `zeesm.pm25` (PM2.5); a maker's `pm25` | none (µg/m³) |
| `pm10_measurement` | a maker's `pm10` | none (µg/m³) |
| `tvoc_measurement` | a maker's `voc` in ppb or ppm | ppb to ppm |
| `illuminance_measurement` | `zeesm.illuminance` | none (lux) |
| `occupancy` | `zeesm.occupancy`; an IAS motion zone's alarm; a maker's `occupancy` or `presence` | none |
| `contact` | an IAS contact zone's alarm; a maker's `contact` | a maker's `contact` is true when closed: `open` is its negation |
| `water_leak` | an IAS water zone's alarm; a maker's `water_leak` | none |
| `battery` (values level, low, voltage, as the device has them) | `zeesm.battery` `battery`; IAS `battery_low`; a maker's `battery`, `battery_low`, `voltage` or `battery_voltage` in mV | mV to V |
| `power_measurement` (voltage, current when present) | `zeesm.power`; electrical measurement `active_power`, `rms_voltage`, `rms_current`; metering `instantaneous_demand` | none (W, V, A); mA to A; one source of power per part |
| `energy_meter` | metering `summation_delivered`; a maker's `energy` | kWh to Wh |
| `button` | `zeesm.button` actions | below |
| `identify` | the Identify cluster | `device.identify` |
| `signal` | the last frame's RSSI and LQI | strength in dBm; LQI 0 to 255 as 0 to 100 % |

A reading carries the time zeesm observed it and a quality: `fresh` when
known and current, `stale` when zeesm restored it at start or the device
went quiet, `unknown` before it reported, `unavailable` while the device is
offline. A reading is sent each time the device reports. `signal` is sent at
start and with a device's reports, at most every 5 minutes.

Left out, because zeesm does not model them or the catalogue has no place
for them:

- `air_quality`: zeesm reads no air quality index;
- `alarm_panel`: zeesm does not model IAS ACE (keypads and alarm panels);
- a valve's `level` and its commands (`open`, `close`, `set_level`);
- a siren's `active` for an IAS warning device, which reports no state;
- a thermostat's second setpoint (the cooling one on a device that heats),
  its occupancy, the setpoint limits a device states (`min_heat_setpoint`
  and the others), and modes outside the catalogue's (`sleep`);
- fan speeds between Fan Control's modes;
- carbon monoxide as a concentration (the catalogue's `carbon_monoxide` is
  an alarm), formaldehyde and the other concentration clusters, flow, soil
  moisture and the other measurements without a catalogue capability;
- tamper, device temperature, power factor, energy returned, generic inputs
  and outputs, power-on behaviour, a maker's settings other than those
  above, Tuya datapoints without a counterpart above, and raw cluster
  access.

### Buttons

A zeesm action name becomes a button part and a press:

| Action | Part | Event |
|---|---|---|
| `single`, `click`, `press`, `short`, `<button>_press_release` | the button | `pressed` |
| `double`, `triple`, `quadruple` | the button | `multi_pressed` with `count` 2, 3, 4 |
| `hold`, `long`, `long_press` | the button | `long_pressed` |
| `release`, `hold_release`, `long_release` | the button | `released` |
| `on`, `off` (a remote's On/Off commands) | `on`, `off` | `pressed` |
| `toggle` | the endpoint's part | `pressed` |
| `brightness_step_up`, `brightness_step_down` | `up`, `down` | `pressed` |
| `brightness_move_up`, `brightness_move_down` | `up`, `down` | `long_pressed` |
| `brightness_stop` | the part that was held | `released` |

The button is the rest of the action's name: `single_left` is `left`
pressed, `button_2_double` is `button_2` pressed twice, `1_single` is
`button_1`. An action without a button word is the endpoint's own part. A
remote whose second endpoint sends On/Off and Level Control commands too has
`ep2_on`, `ep2_off`, `ep2_up` and `ep2_down` for them. A
press followed by its release (`on_press`, then `on_press_release`) is one
`pressed`. Actions without a counterpart (a cube's rotation and shakes, a
remote's colour commands, `brightness_move_to_level`) are left out. The
module never passes a remote's command on to a lamp; rules do. A part
declares `multi_press` and `long_press` when its actions have them.

## Commands

| Command | zeesm operation |
|---|---|
| `turn_on`, `turn_off` | `switch.set` with `on` |
| `toggle` | `switch.toggle` |
| `set_level` | `level.set`, 0–100 % as 1–254, without switching on |
| `set_color_temperature` | `color.temperature.set` in mireds |
| `set_color` | `color.xy.set` (`rgb` and `hs` converted to xy), or `color.hs.set` on a lamp with hue and saturation only |
| `identify` | `device.identify`, at most 60 s at a time |
| `window_covering` `open`, `close`, `stop` | `cover.open`, `cover.close`, `cover.stop`; on a maker's covering its motor word (`state` `OPEN`, `CLOSE`, `STOP`) through `tuya.set` or `vendor.set`, or without one the position 100 % or 0 % |
| `window_covering` `set_position`, `set_tilt` | `cover.position.set`, `cover.tilt.set` in percent open; a maker's `position`; `set_tilt` only on a covering with slats |
| `thermostat` `set_setpoint` | `thermostat.heating_setpoint.set` (the cooling one on a device without heating); a maker's `current_heating_setpoint` or `occupied_heating_setpoint`; within the catalogue's 4 to 35 °C and the device's range |
| `thermostat` `set_mode` | `thermostat.mode.set` with the system mode; a maker's `system_mode` in its own word, for the modes it has |
| `lock` `lock`, `unlock` | `lock.lock`, `lock.unlock` |
| `fan` `set_speed` | `fan.mode.set` with the nearest mode: 0 % off, up to 33 % low, up to 67 % medium, above high; refused when the fan lacks that mode |
| `fan` `set_mode` | `fan.mode.set` with one of the fan's modes |
| `siren` `start`, `stop` | `warning.start` in emergency mode for `duration` (PT1S to PT30M, 60 s unless given, in whole seconds), `warning.stop`; on a maker's siren its `alarm` setting on and off |

`transition` becomes milliseconds. A command is checked before anything is
sent: a capability the part does not have, or a command of none, is refused
with 1002; an unknown argument, a missing or wrong one, or a value outside
the catalogue's or the device's range (a kelvin above the lamp's limit) with
1003; an unknown device with 1001; a command while the network is not
running with 1006. The deadline is zeesm's admission time (at most 60 s
ahead) and transmission budget (at most 2 minutes); a command is never sent
after it.

| Outcome | When | Evidence |
|---|---|---|
| `confirmed` | the device reported what the command asked for: its new on/off, level or colour within 3 s of acknowledging it, a thermostat's setpoint or mode and a lock's state within 30 s, a covering's position within 120 s, a fan's mode or a maker's setting within 3 s; a report that came before the acknowledgement counts | "The device reported on after the command.", "The device reported position 40 % open after the command." |
| `confirmed` | the device acknowledged a command that has no state (`identify`, a covering's `stop` or a maker's motor word, a warning device's `start` and `stop`) | "The device acknowledged the command." |
| `sent` | the device acknowledged but did not report its new state | "The device acknowledged the command but did not report its new state." |
| `sent` | the radio sent it and the device does not confirm | "The radio sent the command; the device does not confirm it." |
| `failed` | the device or the network refused it, or it was not sent before its deadline; the device reported another state | `error` in plain words |
| `unknown` | no answer before the deadline | "The command went out; no answer came before the deadline." |

## Long operations

| Kind | What happens |
|---|---|
| `pairing_window` | the whole network opens for 1 to 254 s (180 s unless set), the longest Zigbee allows; a longer window is refused (-32602). `running` with until when ("The Zigbee network is open for pairing for 180 s, until 10:03:00 UTC."); `done` with "The Zigbee network was open for pairing for 180 s; 2 new device(s) joined."; `operation.cancel` closes it at once. A new window replaces the one open on the same network. |
| `interview` | `device.interview` of the device, keeping its settings; `done` when its description was read again |
| `diagnostics` | `diagnostics.scan` of the coordinator; `done` with its firmware and channel |
| `firmware_update` | installs an update a check found ([below](#firmware-updates)) |
| `network_stop`, `network_start`, `network_restart` | stop a network and free its radio, start it, restart it. A stopped network stays stopped after a restart of the module, until it is started. 1002 for a network zeesm never ran; 1004 while another of these or a set-up conversation works on it |
| `network_map` | who hears whom on a network: the neighbour tables of the coordinator and the routers, as links with their link quality |

`device.remove` asks the device to leave the network and then deletes it,
also when it does not answer (a sleeping device).

## Firmware updates

The module offers `firmware` in `hello` and does what the
[module protocol](../contracts/module-protocol.md#firmware-updates) asks,
with zeesm's OTA in its core:

- **What it reports.** Every device with an OTA Upgrade client cluster
  carries `firmware`: `installed`, the image file version the device
  reports (`0x` and eight hex digits, as zeesm's identity holds it), while
  `versions.software` stays the software build people recognise
  (`SWBuildID`). After a check, `update` is the image found: its `version`
  in the same form, its `size`, release notes as `notes_url` when they are
  an `https://` address, `sleepy` for an end device that sleeps,
  `keep_powered` for one on mains power, and a `duration_s` the module
  works out from the size. `checked_at` is when it last looked the device
  up.
- **`firmware.check`** maps to `device.ota.check` for one device and to
  `network.ota.check` for all, one running network after the other; the
  module answers `accepted`, reports every device it looked up, and ends the
  check `done` with how many it looked up and found ("23 devices looked up;
  2 updates found."), or `failed` when no source could be read. A second
  check meanwhile is 1004. The only source is the folder `firmware/` in the
  module's data folder, where a person puts OTA files; nothing is read from
  the internet.
- **`operation.start`, kind `firmware_update`,** with `options.version`
  maps to `device.ota.schedule` with the check that found that image, from
  now on, and sets `updating`. A device only a check of all found is looked
  up again first. It is refused with 1003 when that version is not offered,
  1002 for a device that takes no updates, 1004 while the device is updated
  and 1006 while its network is not running. A sleeping device is offered
  the image and fetches it when it wakes: the operation is `queued`
  ("Waiting for the device to wake up; it fetches the update then."); then
  `running` with
  the transfer's progress, at most once a second; then `done` when the
  device reports the new file version after its restart, which the module
  reports as `installed` with the new `versions.software`. `failed` says
  why in plain words (the image's digest did not match, the device refused
  it, it did not come back within the time zeesm allows).
- **One update per network at a time:** the others are `queued` ("Waiting
  for its turn: one update runs on a network at a time.").
  `operation.cancel` stops one that waits or is being sent
  (`device.ota.unschedule`, or ending the transfer); one the device is
  installing answers 1004.
- **Restarts:** an update that waits is kept across a restart of the module
  (`firmware-updates.json`), and the module then reports `updating` again
  with the same operation; one that was being sent is not carried on: it is
  reported without `updating`, and the core ends it.

## A device that is back, and reconnecting one

What the module does for the [module protocol](../contracts/module-protocol.md)'s
"A device that is back" and "Reconnecting a device", so that a plug that
had a power cut shows its state again and a device that does not answer is
brought back from its page.

**Reading a device again.** The module offers `refresh` in `hello` and
answers `device.refresh`:

- for a device that is awake (mains powered, or a router on batteries):
  `{}`, and what the device answers to zeesm's `device.refresh` arrives as
  readings, as reports do; a device that does not answer sends nothing.
  zeesm reads one device at most once every 10 s; a request within that
  time is answered `{}` too;
- 1002 for a sleepy end device: it is not read on request, and reports when
  it wakes up;
- 1006 while the network is not running, 1001 for a device it does not
  know.

The module also reads a device again by itself when it comes back online or
announces itself after a power cut, at most once a minute per device.

The module kit keeps the device's readings while it is away and marks them
stale once it is back, so the core's snapshots agree with what it shows.

**The reconnect conversation.** `hello` lists `{"id": "reconnect", "title":
"Reconnect a Zigbee device", "purpose": "reconnect"}`. Started with
`setup.start`'s `device`, the device's id (its IEEE address):

1. A device it does not know is 1001; without `device`, or while the
   device's network is not running, an `error` step. A device that answers
   (`online`) ends it at once: `done` naming it.
2. Otherwise the module opens the device's network for joining with
   zeesm's pairing command for at most 254 s, one permit to join, and
   answers a `progress` step: "Waiting for “<model>”", with what to do:
   "Switch it off at the wall and on again" (a mains device) or "Take
   its battery out and put it back" (a battery device), and how long the
   network stays open, told again as it runs down (at most once a minute,
   as `setup.updated`). While a pairing window is open on that network it
   answers 1004.
3. **The same device joins again** (its IEEE address: a rejoin or a device
   announce): it stays the same device, with the same id, interview,
   groups and bindings; the module reports it `online` with `joined_at` and
   without `left_at`, reads it as for `device.refresh`, closes the network
   and sends `done` with `device` its id.
4. **A different device joins** in that time: it is interviewed and added
   as a new device (`inventory.changed`, `added`), the network is closed,
   and `done` names the new device; the core offers to put it in the old
   one's place.
5. **The time runs out without it:** the network is closed and the module
   sends a `choice`, "“<model>” did not come back", with `again` ("Open
   again", another 254 s, opened only when the person chooses it) and
   `stop` (`done` without `device`).

A conversation left alone ends after 30 minutes, as the module's others do;
its permit to join has closed by then.

## Health

| State | When |
|---|---|
| `starting` | the application or the network starts |
| `ok` | the network runs |
| `degraded` | no radio is set up yet (the detail says to start the set-up); the network is stopped, or runs with a fault; the radio holds no network (the detail names the set-up that restores it) |
| `failing` | the application did not start, or the radio cannot be reached (zeesm keeps trying) |

Each network is listed under `networks` with its zeesm id, as Settings ›
Networks shows networks ([module protocol](../contracts/module-protocol.md)): `type`
`zigbee`, its radio (with its chip and firmware), its channel, how many
devices it has, that it pairs and backs up, that it can be stopped and
started and its map read (`control`, `map`, once zeesm has run it), and the
set-up conversations
that manage it. The module's `hello` says `connects: [zigbee]` with the
makers people look for. Each device names the network it is on.

## Its data

| In the data folder | Holds |
|---|---|
| `zeesm.toml` | each network's radio, as the set-up wrote it, and whether the network starts with the module |
| `zeesm/zeesm.sqlite` | the network, its keys, its coordinator checkpoints, and each device's interview |
| `zeesm/` | zeesm's other files (Green Power, firmware images) |
| `firmware/` | OTA files a firmware check offers; the module creates it empty |
| `firmware-updates.json` | the updates that wait, followed again after a restart |
| `left-out-radios.json` | the serial ports a person left out of the radio searches |
| `module.lock` | held while the module runs |

`backup` never stops the network. It asks zeesm first for a fresh
coordinator checkpoint where the radio can be read while it runs
(EmberZNet), then writes `zeesm.toml`, a consistent copy of the database
(SQLite's `VACUUM INTO`) and the other files into the folder given, and
lists them with sizes and hashes. The checkpoint in the copy is that live
capture; a Z-Stack radio is read only while its network is stopped, so for
Z-Stack it is the capture of the module's last orderly stop (a restart, an
update, a shutdown).

A restored folder on a machine whose radio holds no network is offered
`restore_checkpoint` by the set-up. The network ran on after its
checkpoint, so its devices have seen frame counters above the ones the
checkpoint holds, and a radio that started from those would be ignored by
them. The restore therefore raises every outgoing counter (the network
frame counter, each link key's transmit counter, EmberZNet's APS counter and
measured bound) to one value above all the old radio can have used:

> the checkpoint's highest counter, plus 2,500 for Z-Stack (which saves its
> counters only from time to time), plus one counter per millisecond since
> the checkpoint was captured, plus 60,000 for the time the capture took to
> read the counters and 1,024 for frames still queued in the old radio.

This is safe because a radio cannot send more than one secured frame per
millisecond (a frame takes more than 2 ms on air): from the capture until
the old radio was switched off, which the person states before the restore,
it used fewer counters than milliseconds passed. A network's counters only
have to grow under its key, so skipping ahead costs nothing but counter
space: a day costs 86.4 million of 4.3 billion. A checkpoint about 49 days
old exhausts the range and is refused, as is a clock behind the capture.
zeesm uses the same rule when it imports a Zigbee2MQTT coordinator backup.

## Limits

| Limit | Value |
|---|---|
| Operations followed at once (commands, windows, interviews, set-up steps) | 256 |
| Commands in progress | 64 (the kit) |
| Acknowledged commands waiting for the device's report | 256; 3 s each, 30 s for a thermostat or lock, 120 s for a covering |
| Open set-up conversations | 1; one left alone for 30 minutes ends |
| Networks | one per radio, at most 16 (zeesm's limit) |
| A pairing window | 254 s |
| Devices | zeesm's limit, 1,000, all networks together |
| Waiting for a network to run in a set-up | 2 minutes |
| `backup` | 40 s for the checkpoint, then the copy |
| A reconnect conversation's wait | one permit to join of at most 254 s, the next opened by the person |

## What is verified

The module has run with HomeSM's core on an SMHUB Essential, HomeSM
installed there as a package, with a network of 6 real devices on the hub's
first radio.

The tests run on emulated coordinators (zeesm's own Z-Stack, EmberZNet and
generic coordinator emulators, `tests/homesm_module.rs` in zeesm, with this
test acting as the core over the protocol):

- hello and its refusal (1006), health, the inventory and values snapshots,
  subscribe and a resumed subscription without a gap;
- a command confirmed by the device's report, refusals 1001, 1002 and 1003;
- one device with Window Covering, Thermostat, Door Lock, Fan Control,
  Pressure, CO₂, PM2.5 and IAS WD: its capabilities, features and limits;
  `set_position`, `close`, `set_tilt`, `lock`, `unlock`, `set_setpoint`,
  `set_mode` and `set_speed` each confirmed by the attribute the device
  reported, a siren's `start` confirmed by its acknowledgement; the
  readings in the catalogue's words (position 0 % open after `close`, fan
  speed 67 % for `medium`); an out-of-range setpoint and an unknown fan mode
  refused with 1003;
- a remote's presses as `pressed`, `long_pressed` and `released` of its
  `on`, `up` and `down` parts;
- a pairing window of 600 s refused, one of 254 s and its cancellation, an
  interview, a removal, a backup and its file list, shutdown;
- the `network` set-up making a new network and taking over a network on
  Z-Stack and on EmberZNet coordinators, and restoring a Zigbee2MQTT
  coordinator backup onto a blank Z-Stack coordinator;
- a two-channel Z-Stack relay as parts `main` and `ep2`;
- two networks, each with its own devices, pairing and conversations: one
  set up by hand on the generic emulator, then "Add another Zigbee network"
  (the first network's radio listed as used and not offered) taking over an
  emulated EmberZNet coordinator's network beside it; their titles,
  channels and device counts; a pairing window refused without
  `options.network`, windows open on both side by side, each radio seeing
  only its own; the channel conversation on the second network, both
  channels as they were; "Which Zigbee network?" for a conversation started
  without one; a backup holding both;
- the conversations for groups, scenes, bindings, the map and the channel;
  a light found by Touchlink, blinking and added; the network moved to a
  blank radio; new networks that were not finished; the radio search
  stopped;
- a network stopped, started and restarted;
- a device that leaves and joins again, one reconnected as itself, an awake
  device read again and a sleepy one refused;
- a firmware file in the folder found and installed;
- a backup of a running module restored into another data folder onto a
  blank radio, for the generic emulator (its new radio continued more than
  61,024 counters above the old one, and a device confirmed a command
  afterwards) and for EmberZNet (the radio received the network's security
  state and the same devices came back);
- an orderly stop on SIGTERM.

Memory. The core starts the module with a cap of 48 MiB (`--memory-mib 48`,
the data segment `RLIMIT_DATA` limits). Measured on x86-64 (musl, the
module build, under that cap) against the generic emulator, with the test
acting as the core: both snapshots, a subscription, a command and a backup,
then 5 s:

| Devices | Data segment (`VmData`) | Anonymous resident | Peak resident |
|---|---|---|---|
| 200 | 15.3 MiB | 6.8 MiB | 21.8 MiB |
| 500 | 21.8 MiB | 13.3 MiB | 29.2 MiB |
| 1,000 | 31.5 MiB | 22.9 MiB | 41.5 MiB |

Resident memory includes 15.0 MiB of program pages, which the cap does not
count. The cap therefore covers zeesm's limit of 1,000 devices with 16 MiB
to spare for start-up, set-up and backups, when each device reports one
value, as these emulated ones do. Devices with more values need more: in a
simulated home of climate sensors, plugs and lights, 800 devices fit under
the cap on a PC, and with 1,000 the module ended at it. A
failed allocation ends the module, which the host then restarts.

On an SMHUB Essential (512 MB, RISC-V), in a simulated home of 54 Zigbee
devices, the module held 14.8, 15.2 and 17.5 MB resident in three runs, five
minutes after it was switched on (30 December 2026, zeesm 1a9212f4); 5.4 to
5.5 MB of it is its own, the rest is program code, whose share differs from
run to run. The version before held 24.3 MB there, 9.4 MB its own: it kept a
second, larger copy of every device's record, and the code only its start
uses.

The translation, the commands and outcomes and the backup copy have unit
tests. On Windows 11, `zeesm.exe` answered on a named pipe: the WebSocket
handshake, hello, health `ok`, the three emulated devices, a command
`confirmed` by the device's report, a backup and shutdown.

Builds, by [`packaging/module.sh`](../../packaging/module.sh), with `--profile
module` (size-optimized, fat LTO) and the features
`homesm-module,radio-znp,radio-ezsp`; the sizes are those of zeesm's commit
`5e7fc64`:

| Target | File | Size |
|---|---|---|
| `x86_64-unknown-linux-musl` | `zeesm.x86_64` | 23.7 MB |
| `aarch64-unknown-linux-musl` | `zeesm.aarch64` | 20.6 MB |
| `armv7-unknown-linux-musleabihf` | `zeesm.armv7` | 21.5 MB |
| `riscv64gc-unknown-linux-musl` | `zeesm.riscv64` | 21.1 MB |
| `x86_64-pc-windows-gnu` | `zeesm.exe` | 22.6 MB |
| `aarch64-linux-android` | `zeesm.android_aarch64` | 21.4 MB |
| `armv7-linux-androideabi` | `zeesm.android_armv7` | 16.2 MB |

The same with the plain release profile is about 30 MB on RISC-V and 37 MB
on x86-64. On x86-64 the size-optimized build's resident program pages were
15.0 MiB instead of 19.4 MiB, with the same data memory. zeesm's HTTP API,
release updater, signed catalogs and imports are still linked in; they are
not used in this role.

Not verified: any real radio but that hub's first one, the memory cap
under load, a restore onto a
real second radio, two networks on real radios (an SLZB-Ultima3's two, an
SMHUB's two), and devices whose catalogue entries zeesm transcribed without
physical checks. Acceptance needs at least 20 real devices on each radio
family ([test set-up](../development/test-setup.md)).
