# The MQTT devices module

The module `mqtt` ("MQTT devices") connects devices that another program
announces on an MQTT broker: the devices of Zigbee2MQTT bridges, read from
each bridge's own typed list, and the devices announced in the MQTT
discovery format (Z-Wave JS UI, OpenMQTTGateway and Theengs, Valetudo,
ESPHome over MQTT, ebusd, rtl_433, TeslaMate, programs of one's own: [adding-your-own.md](../adding-your-own.md#a-program-that-announces-its-devices)). It is a
role of the HomeSM executable
(`homesm module mqtt`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup` and
`remove`, and two set-up flows: `add` ("Add MQTT devices", purpose `add`) and
`broker` ("Set the MQTT broker").

## Where it belongs

MQTT devices are a small integration for the local network, built into
HomeSM's program and run as a process of its own, by the rules of
[architecture.md, "How many, and where each kind lives"](../architecture.md#how-many-and-where-each-kind-lives).
It reads what programs announce; devices nobody announces are the
[described devices](described.md)' to read, and Tasmota devices the
[Tasmota module](tasmota.md)'s. A device HomeSM reaches through a module of
its own (Zigbee through [zeesm](zigbee.md), ESPHome over its native API,
Shelly over its local API) is better added there, where commands come back
with outcomes.

## The broker

The `broker` flow starts with a choice when HomeSM's own broker,
[mqttsm](mqttsm.md), is on this machine (the core names its socket with
`--mqtt <socket>`, on Linux and macOS): `home` ("HomeSM's MQTT broker"),
reached on the socket with every right and no password; `other` ("Another
broker"), a form with its address, port (1883), user name and password; or
`none` ("No broker"). Without the socket it starts at the form. The module
connects and waits for the broker's answer before it saves either; a refused
password or an unreachable broker comes back as the form, or the choice,
with the reason. An empty password keeps the saved one for the same broker
and user; an empty address removes the broker. Its last step names where
the devices are added next by the app's path, as the guide does: "Add a
device > Wi-Fi or cable > MQTT".

One connection serves every bridge: HomeSM's own MQTT client, MQTT 3.1.1 at
QoS 0, keep-alive 30 s, connecting again by itself after 1 s, doubling to
60 s. It accepts packets of up to 8 MiB, as a bridge's list of devices grows
with its network; any other message over 256 KiB is dropped.

## Zigbee2MQTT bridges

A bridge is found by its retained topics under any base topic of one level
(`zigbee2mqtt` unless set otherwise there): `+/bridge/devices` (its devices,
each with its IEEE address, its name, its maker and model and its
`exposes`), `+/bridge/state` (`online` or `offline`, its last will) and
`+/bridge/info` (its version). At most 8 bridges are followed.

For each device added the module follows `<base>/<name>` (its state, a JSON
object) and `<base>/<name>/availability`, and sends commands to
`<base>/<name>/set` and questions to `<base>/<name>/get`, never retained.
Devices are known by their IEEE address, never by their name: a device
renamed at the bridge is followed under its new name when the bridge's list
says so, and a device whose `exposes` changed (a new Zigbee2MQTT release)
gets its parts again from them.

### Adding devices

`setup.start` with `add` answers, when the broker is set and connected, a
`choice` of the devices the bridges list that are not added yet, each
entry's id being the device's id (`zigbee_` and its IEEE address in 16
hexadecimal digits), its title its name at the bridge and its text its maker,
its description and its bridge ("Aqara Temperature and humidity sensor,
through Zigbee2MQTT (zigbee2mqtt)"); and, for a bridge with more than one new
device, `bridge:<base>` ("All 5 new devices of zigbee2mqtt"). The
coordinator, devices the bridge does not support, devices disabled there and
devices not yet interviewed are left out. Without a broker the answer is an
`error` that says to set one; with a broker that cannot be reached, its
reason. Choosing adds the devices at once; `done` says how many, and what of
each could not be placed.

A device added keeps its plan in the module's file: its parts and how each
value is read and set. So it goes on working while its bridge's list is
missing, and its parts and their ids stay as they were until its `exposes`
change.

### Parts and capabilities

Each of a device's exposes becomes a value of a part. A specific expose's
endpoint (`l1`, `left`) is a part of its own; everything else is on `main`.

| Expose | Capability | Conversion |
|---|---|---|
| `light`, `switch`: `state` | `onoff` | `value_on`, `value_off` |
| `brightness` | `level` (feature `transition`) | `value_min`–`value_max` (0–254) to percent |
| `color_temp` | `color_temperature` | mireds to kelvin; its range as the part's limits |
| `color_xy`, `color_hs` | `color` | `{x, y}` or `{hue, saturation}` |
| `cover`: `state`, `position`, `tilt` | `window_covering` (features `position`, `tilt`) | `OPEN`, `CLOSE`, `STOP` |
| `lock`: `state` | `lock` | `LOCK` locked, `UNLOCK` unlocked |
| `climate`: `occupied_heating_setpoint` or `current_heating_setpoint`, `system_mode`, `running_state`, `local_temperature` | `thermostat`, `temperature_measurement` | modes `off`, `heat`, `cool`, `auto` (and `heat_cool`), `fan_only`, `dry`, the device's own as the part's options; running `idle`, `heat`, `cool`, `fan_only` as idle, heating, cooling, fan |
| `fan`: `state`, `mode` | `onoff`, `fan` | the device's modes as the part's options |
| `contact` | `contact` | `open` is the expose's `value_on` (`false`: Zigbee2MQTT's `contact` is true while closed) |
| `occupancy`, `presence` | `occupancy` | |
| `water_leak`, `smoke`, `carbon_monoxide` | `water_leak`, `smoke`, `carbon_monoxide` | |
| `temperature`, `humidity`, `pressure`, `illuminance`, `co2`, `pm25`, `pm10` | the measurement of the same name | °F to °C, kPa and Pa to hPa |
| `power`, `voltage` (V), `current`, `energy` | `power_measurement`, `energy_meter` | kW to W, kWh to Wh, mA to A; the power as the device signs it; `energy` is Zigbee2MQTT's energy drawn, `imported` |
| `produced_energy`, `energy_produced` | `energy_meter` `exported`, on the part of its endpoint, beside `energy` | kWh to Wh; a meter's energy out, never counted as the home's use |
| `energy_produced_a`, `reverse_energy_b`, `produced_energy_tier_1` and the like: a channel's, a phase's or a tariff's energy out | `energy_meter` `exported`, a part of its own labelled with the expose's label, with no `imported` reported; beside a `produced_energy` or `energy_produced` of its endpoint a reading total of its own, as its share | kWh to Wh |
| `gas` (a gas counter's, a meter interface's), `water_consumed` (a water meter's, a valve's with a meter), in a unit of volume | `gas_meter` `volume`, `water_meter` `volume`, each on a part of its own, `gas` or `water` (`gas_2`… for a second of one kind), of that kind, labelled with the expose's label | m³, ft³, CCF and US gallons to litres; never an `energy_meter`'s. A watering valve's `water_consumed` beside GiEX's marks of its last watering (`irrigation_start_time`, `last_irrigation_duration`: that watering's) and a heat meter's (beside its `cumulative_heat`: the water through it) are readings; a valve's total beside settings of irrigation (FrankEver's FK-BV05) is a water meter's |
| `flow`, `flow_rate` | `flow` of the device's one gas or water meter; with both or neither, a reading | m³/h, L/h, ft³/min and gallons a minute to litres a minute |
| `battery`, `battery_low`, `voltage` (mV) | `battery` | mV to V |
| `linkquality` | `signal` `quality` | 0–255 to percent |
| `action` | `button` events | `single` pressed; `double`, `triple`, `quadruple` multi_pressed with their count; `hold` long_pressed; `release` released; `button_1_single`, `left_hold` and `single_left` on a part per button; a word that is no press (`on`, `brightness_move_up`) a button of its own, pressed when it comes |
| any other numeric, enum or text expose that is only reported | `reading`, a part of its own labelled with the expose's label | by its unit to the value of its quantity (`°C` temperature, `L/h` volume flow, `h` time); a name with `total` a total; an enum or a text as text |

What is settable and has no capability (a device's settings: `led_disabled_night`,
`boost_time`), an expose of the category `config`, and a numeric expose
whose unit has no quantity are left out and named when the device is added.
A device has at most 32 parts and a remote at most 16 buttons.

Its kind follows its exposes: a gas or a water meter when its totals are
all of that one meter, none is energy and nothing on it is controlled (a
valve with a meter is its switch); a light, a switch, or a plug when
its description says plug or socket; a blind, a lock, a thermostat (a
radiator valve when it has a valve position or a heating demand), a fan; a
contact, motion, leak, smoke, light or climate sensor; a remote for an
`action`. The gas and water exposes are named as Zigbee2MQTT's published
device pages name them for a DIY gas counter (MiCASAGasCounter), Develco's
meter interface (ZHEMI101), Tuya's ultrasonic water meter and water valve,
FrankEver's water valve (FK-BV05), GiEX's watering valve (GX02) and Tuya's
heat meter; a device whose gas or water total has another name gives it as
a reading. A Zigbee2MQTT heat meter's heat, temperatures and flow are
readings too.

### Its state

Zigbee2MQTT keeps no device's state on the broker unless set to, so after the
module starts and whenever the broker is back, each device is asked once,
with one `/get` of the properties it can be asked for (at most 8), one device
every 250 ms, so that the Zigbee network is not flooded. A device that
cannot be asked (most battery devices) reports at its next change. Of each
state message only what changed is told the core, and every `action`.

### Commands and their outcomes

| Command | Sent | Outcome |
|---|---|---|
| `onoff` turn_on, turn_off, toggle | `{"state": "ON"}`; a toggle is sent as on or off when the state is known, `TOGGLE` otherwise | `confirmed` when the state shows it; `sent` for a `TOGGLE` |
| `level` set_level, `color_temperature` set_color_temperature | the device's own scale, with `transition` in seconds | `confirmed` when the state shows it (within 1 %) |
| `color` set_color | `{x, y}`, `{r, g, b}` or `{hue, saturation}`, as the colour came | `sent`: the device answers in its own colour form |
| `window_covering` open, close, stop, set_position, set_tilt | `OPEN`, `CLOSE`, `STOP`, `position`, `tilt` | `sent`: a blind takes longer than a deadline to get there |
| `lock` lock, unlock; `thermostat` set_setpoint, set_mode; `fan` set_mode | the device's own words | `confirmed` when the state shows it |

A command waits for its state until its deadline, then ends `unknown`. A
command to a device that is offline, or while the broker is not connected,
ends `failed` with the reason. A command a part does not have is refused
with 1002, and one without its argument with 1003. At most 16 commands per
device wait for their state.

## MQTT discovery

A device announces itself with retained configs under the discovery prefix
`homeassistant/`: one per entity
(`<component>/[<node_id>/]<object_id>/config`), or one for the whole device
(`device/<object_id>/config`, its entities under `components`).
The module follows both, writes out the configs' abbreviations (`stat_t`,
`cmd_t`, `val_tpl`, `dev`, `ids` and the rest, as the format defines them),
puts the base topic `~` back in their topics, the device's `~` in its
components' too, and groups the entities by their device: the first of the
device's identifiers or connections, else the entity's own unique id,
within the node of the config's topic (its `<node_id>`, or the first level
after `device/`). Configs under one node never join a device announced
under another, whatever identifiers they name: a device's key is
`<node>/<identifier>`, or the identifier alone when it is the node's name or
the topic has no node. On HomeSM's broker an account limited to its own
node therefore announces only its own devices. An empty config removes its
entity. At most 2,000 configs of 64 KiB each are
kept, and 48 entities of a device are read.

What the module already reads in its own format is not offered twice: the
configs of Zigbee2MQTT (its origin, or a device identifier `zigbee2mqtt_…`),
and those of HomeSM's own face (origin `homesm`).

### Adding them

A device is added by a person, never by itself. The `add` choice lists the
devices announced and not added yet beside the bridges' devices, each
entry's id being `mqtt_` and its key made plain (`mqtt_a4c1380b2c3d`; a
device whose id another device has already is not added, and is named), its
title the name it announced and its text its maker, its model, its program
and every topic HomeSM will publish to for it ("Athom PG01, announced on
MQTT by ESPHome 2026.10.1. HomeSM will publish to plug9/set.", or "HomeSM
publishes nothing for it." for a device that is only read); and, with more
than one, `announced:all` ("All 4 devices announced on MQTT"). A device
announced with nothing this module can serve is not listed. A device made
only of numbers, choices, texts and buttons is listed like any other, with
no kind: the core asks the person for one.

A device added keeps its plan. When its configs change it gets a new plan,
unless the new one would lose parts or publish what was not listed when the
device was added: its configs arrive one by one after a start, and a config
removed at its source leaves the device as it was. Two cases are told:

- Its program announces another set of components: a device's config with
  its components, announced again while the module runs, that would lose a
  part, or any config that brings a part the device does not have while it
  would lose another. The "left out" gains "its program now announces
  another set of components; remove the device and add it again to take
  them". A device announced with one config per component that stops
  announcing one keeps that part, and nothing says so.
- Its program announces a command to a topic, or with a template or a fixed
  payload, that the device's plan does not have: HomeSM publishes only where
  the person was shown when adding it. The "left out" gains "its program
  now announces commands to other topics or with other payloads; remove the
  device and add it again to take them".

The module's health repeats each line with the device's name until the
device is removed or its program announces what the device has again.

### Entities

| Component | Capability | How |
|---|---|---|
| `sensor` with the device class `temperature`, `humidity`, `pressure` (hPa, mbar, kPa, Pa, bar), `illuminance` (lx), `battery` (%), `power`, `voltage`, `current`, `energy` (Wh, kWh: see below), `carbon_dioxide`, `pm25`, `pm10`, `signal_strength` (dBm) | the measurement, `battery` (a home battery's `energy_storage`: see below), `power_measurement`, `energy_meter`, `signal` | on `main` while it has none of the kind, else on a part of its own; energy out, a power out and a home battery's as below |
| `sensor` with the device class `gas`, `water`, `energy` that is heat or gas (Wh, kWh, MWh, MJ, GJ), `volume_flow_rate`, and a heat or water meter's power and temperatures named so | `gas_meter`, `water_meter`, `heat_meter` | each meter a part of its own: see "Gas, water and heat" below |
| any other `sensor` | `reading`, a part of its own labelled with its name | by its unit to the value of its quantity, a `total…` state class a total; no unit a text |
| `binary_sensor` with the class `door`, `window`, `opening`, `garage_door`, `motion`, `occupancy`, `presence`, `moisture`, `smoke`, `carbon_monoxide`, `battery` | `contact`, `occupancy`, `water_leak`, `smoke`, `carbon_monoxide`, `battery` `low` | `payload_on`, `payload_off` |
| any other `binary_sensor` | `reading` text, `on` or `off` | |
| `switch` | `onoff` | `payload_on`, `payload_off`, `state_on`, `state_off` |
| `light`, the default schema and `json` | `onoff`, `level` (`brightness_scale`), `color_temperature` (mireds, or kelvin with `color_temp_kelvin`), `color` (`xy` or `hs`, by the supported colour modes) | separate topics, or one JSON state and command |
| `cover` | `window_covering` | `payload_open`, `payload_close`, `payload_stop`; the position between `position_closed` and `position_open` as 0–100; its state as moving or stopped |
| `lock` | `lock` | `payload_lock`, `payload_unlock`; `state_locked`, `state_unlocked`, `state_jammed` |
| `climate` | `thermostat`, `temperature_measurement` | modes `off`, `heat`, `cool`, `auto` (and `heat_cool`), `dry`, `fan_only`; the action `idle`, `heating`, `cooling`, `fan`, `drying`, `defrosting`, `preheating` as they are; °F to °C; `min_temp` and `max_temp` as the setpoint's limits |
| `fan` | `onoff`, `fan` | its percentage within `speed_range_min`–`speed_range_max`, its preset modes as its modes |
| `event` | `button` events | its event types: one with `double`, `triple`, `quadruple` multi_pressed with the count, `long` or `hold` long_pressed, `release` released, the rest pressed |
| `device_automation` triggers of a `button…` type | `button` events | a part per subtype; the trigger's payload on its topic is the press |
| `number` | `number`, a part of its own labelled with its name | its `min`, `max` and `step` as the part's limits, 1, 100 and 1 where they are left out; its state read as a plain, finite number (`nan` and `inf` are not read); its `unit_of_measurement` is not shown, and named as such when it is added |
| `select` | `choice`, a part of its own | its `options` as the part's options; a state that is not one of them, as it came or trimmed, is not read |
| `text` | `text`, a part of its own | its longest the smaller of its `max` and 255 as the limit `max`, a reading cut there and kept with its spaces; its `pattern` is not checked: the program refuses what it does not take |
| `button`, of any device class (`restart` and `identify` too) | `push_button`, a part of its own | a press sends its `payload_press` (`PRESS` unless set) |

**Energy drawn and energy out.** A `sensor` of the device class `energy`
in Wh or kWh with the state class `total_increasing` and no last reset
(`last_reset_value_template`, `last_reset_topic`) is an `energy_meter`:
`imported` for energy drawn, which the core counts as the home's use, and
`exported` for energy out, whose name says the energy went out (returned,
produced, generated, exported, fed in, injected, sold, received unless the
grid or "from" follows it, out as a word of its own that no number follows
and no outlet comes before, its number between them or not ("Energy out",
but not "Out 1 energy", "Socket out energy" or "Relay 1 out energy"),
minus, `A-`, reverse, a yield, solar or PV, "Lieferung", "Energía
devuelta", "Energia esportata"…; not inside the name of something that
draws energy, such as a fridge's "Refrigerador", and not beside a pump, a
heater, a fan or steam for the sun, a generator, a return or reverse:
"Solarpumpe", "Return fan"); a vehicle's discharge is energy out too
("EV battery discharge energy" is energy the car gives the home), as are a
vehicle's, a wallbox's or a charger's discharge with no battery named and
"V2H energy", V2H written as one word ("Meter V2 Grid energy" is drawn)
with a word of energy out ("V2G Energie ins Netz") or nothing but whole
words of energy, a total, a unit and numbers beside it ("V2H
Energieverbrauch" is drawn): "V2H Netzbezug", "V2H Ladeenergie" and "V2G
energy from grid" are drawn. It is no `energy_meter` when its name names
the heat or the gas measured, which are no electricity ("Heat energy",
"Heat Meter Energy", "Wärmemenge", "Gas energy", "Gasverbrauch"), with no
word beside it that makes it electricity: beside heat made, a word of
electricity used or of an appliance that heats ("Baseboard heat energy" is
drawn, as electricity is the default; a heat pump's energy is drawn, its
heat is heat); beside a heat meter's heat, district heating's or gas, a
word of electricity or its power alone ("Gas meter consumption" and
"Fernwärme Verbrauch" are gas and heat, "Gas dryer energy" names no gas
measured and is drawn): it is its meter's (see "Gas, water and heat"
below). A `sensor` of the class `energy` in Wh or kWh with the state class
`total`, a total that may go down, and no last reset, whose name says
energy drawn or energy out (not a period's count, heat or gas, nor a
battery's, whatever the device's level), counts both ways in one register: it is its part's `energy_meter`
`net` (on `main` while it has no energy meter, else on a part of its
own), and the part reports no `imported` or `exported` of it, as the
core splits it (a rise drawn, a fall returned); one whose name says
energy out ("Energy export", "Solar yield") is sent turned (`net` =
−value), as it rises with what went out; it pairs with no total,
and among the device's `net` totals a share of a whole or a second total
of the same is a reading. Beside a meter of energy drawn and one of energy
out that pair, a `net` total of their words ("Net energy" beside "Energy
import" and "Energy exported") is their energy, a reading, never a second
meter. It is no meter, but a `reading` of its own (a
total, `energy_total`, with a `total…` state class), when its state class
is `total` and it is no such register, or another class, when it has a
last reset, when it names a time it starts again after, whatever else it says (today,
yesterday, an hour, a week, a month, a year: "Energy Today", "Energy
Yesterday", "Consumo diário", "Energy produced today"), in the languages
these programs' users write, read without accents (a day alone, "Day
energy", "Afname dag", is as often a tariff and names no such time); and
when it names a battery's charge or discharge on a device that gives no
battery percentage (see "A home battery" below), since a battery's charge
on a part without `energy_storage` would be counted as the home's use. A
battery's charge or discharge is "Battery energy in", "Battery Import" and
"Battery Export" with the battery's word right before them ("Battery
Energy Import", "Battery DC import": after a battery's own word, energy or
DC may stand between), "Hausspeicher Ladung", or a discharge with no
battery named whose word stands alone or begins a compound with a word of
energy, "Discharged energy", as a discharge is never a load; not
"Powerwall Site Import", the site's, nor a bare "Speicher" or a store of
heat or water, "Pufferspeicher Ladung", or one with heat,
"Nachtstromspeicher Aufladung", nor beside a thing that draws or a loss,
"Speicherladepumpe", "Akku Ladeverlust", "Batteri ladetap"; not a
charger's, nor a vehicle's, a bike's, a scooter's, a mower's, a robot
vacuum's, a power tool's, a laptop's or a phone's: "Car battery in
energy" and "E-bike battery charge" are drawn. A sensor without a name is
read by its own id in the topic (`grid_import` of
`homeassistant/sensor/pv_monitor/grid_import/config`). Its device's node
and its unique id are not read: they name the device ("pv_monitor") or
hold a MAC address. Any other energy sensor is a `reading` of its own, as
above.

**Gas, water and heat.** Each meter of gas, water or heat of a device is a
part of its own, `gas`, `water` or `heat` (`gas_2`, `water_2`… for a
second meter of one kind), of that kind, labelled with its first total's
name; nothing of it is ever an `energy_meter`'s, so none of it is counted
as the home's electricity. Its totals are `sensor`s of the state class
`total_increasing` with no last reset and no word of a period, as for
energy above (a `total`, a total with a last reset and a day's count are
readings, `volume_total` or `energy_total`, in m³ or L, Wh or kWh; in
ft³, CCF, gallons, MJ, GJ or MWh, units the module reads only for a
meter, they are left out):
- energy that is heat or gas, as above, in Wh, kWh, MWh, MJ (277.778 Wh) or
  GJ (277,777.78 Wh), and energy of any name in MJ or GJ: the gas meter's
  `energy` when its name names the gas as those words do ("Gas
  consumption", "Gas energy", "Erdgas", "Consommation de gaz"), else the
  heat meter's `energy` (a total in MJ or GJ named "Gas" alone is heat);
  energy of the device class `gas` is the gas meter's;
- a volume of the device class `gas` (L, m³, ft³, CCF; US gallons too) the
  gas meter's `volume`, in litres. On a device with a heat meter's energy,
  a volume of the class `water` or `volume` is the heat meter's `volume`
  ("Volume", "Total volume": the water through the heating circuit, never
  the home's water) unless its name names water and no heat ("Water
  meter"), when one of the class `water` is the water meter's; elsewhere
  one of the class `water` (L, gal, m³, ft³, CCF) is the water meter's.
  Gas in the discovery format's MCF is left out, a unit with no quantity here; a
  volume of another class is a reading.

The totals of one value of one meter are weighed by their names as
energy's are ("Each energy is counted once" below): a share of a whole,
and a second total of the same ("Water" beside "Water total"), is a
`reading` of its own (`volume_total` in litres, `energy_total` in Wh), the
meter the whole's; totals named apart ("Cold water", "Garden water") are
each a meter. A total joins the first meter of its kind that has no such
value yet, in the order of the device's config topics; one its meter
cannot be without (a gas meter's volume or energy, a water meter's
volume, a heat meter's energy) else opens a meter of its own, and any
other is a reading (a second volume beside a heat meter that has one). A
gas meter that counts only energy has `volume` listed and never reported.
Each meter keeps its part across a new plan while the topic it was made
from is read: a meter announced later before it gets the next free part.

Then, on a device with that meter's total:
- a `sensor` of the class `volume_flow_rate` (m³/h, L/h, L/min, ft³/min,
  gal/min, in litres a minute) is a meter's `flow` by its name first: when
  it names gas, water or heat ("Gas flow", "Wasserdurchfluss"), the one of
  those the device has, if it has exactly one, and otherwise a reading
  ("Water flow" beside a gas meter); when it names none, the device's one
  meter's; otherwise a reading;
- a power whose name says heat power ("Heat power", "Wärmeleistung",
  "Puissance thermique", "Heat meter power", "Heat_Power_Production") with
  no word beside it of electricity or of its use ("Heat_Power_Consumption",
  "Heating power input", "Electric heating power": the electricity drawn
  for the heat; "Heat pump power" too), or whose name names a heat meter's
  or district heating's heat with no word of electricity beside it
  ("District heating power consumption" is heat), is the heat meter's
  `power`;
- a temperature whose name names the supply ("Supply temperature", "Flow
  temperature", "Vorlauf", "Départ", "Mandata") or the return ("Return
  temperature", "Rücklauf", "Retour", "Ritorno") is the heat meter's
  `supply_temperature` or `return_temperature`, one whose name names water
  and no heat ("Water temperature", "Wassertemperatur") the water meter's
  `temperature`.

A measurement joins the first meter of its kind that has no such value
yet and stays what it is otherwise. A device whose totals are all of one
such meter, with no `energy_meter` and nothing a person controls (a
switch, a light, a lock, a cover, a thermostat, a fan), has that meter's
kind; with one it is that thing.

**Energy out beside energy drawn.** A meter of energy out is `exported` on
the part of the device's meter of energy drawn whose name differs from its
own only by words of direction: every word of its own is a word of energy
out, and the meter of energy drawn has at most one word of its own, one
that tells no energy from another or a total's (consumed, import, Bezug,
from, total). A word of a source (the sun, PV, a yield, generation,
production) is no word of direction: energy out whose own words are only
such words pairs only with energy drawn whose own word is one of energy
used (consumed, import, Bezug…). So "Energy Consumed" and "Energy
Produced", "Grid import" and "Grid export", "Grid Consumption" and "Grid
Feed-in", "Energie Bezug" and "Energie Einspeisung", "Total energy" and
"Total energy returned" are one part's; "Grid import" and "Solar yield",
"Grid energy" and "Solar energy", "Energy" and "Solar Energy", "Total
Power" and "Solar Power" are not. Each meter of
energy drawn takes one, the first that can in the order of the device's
config topics. A meter of energy out that pairs with none is a part of its
own, labelled with its name, its `energy_meter` with `exported` and no
`imported` reported.

**Power.** A `sensor` of the device class `power` (W, kW) is as the device
signs it, unless its name says energy out (power produced, returned, fed
in, solar…): then it is its part's power with its sign turned. One that
pairs with no power drawn goes, once the others are placed, to the part
of a meter of energy out that pairs with none and has no power yet, where
its total shares a word of the power's, power and energy words and
numbers set aside (the first such in the order of the config topics:
"PV1 Power" to "Total PV Generation", never to "Total Grid Sell"), else
to `main` where it holds no energy meter and no power, else to a part of
its own: never beside a meter of energy drawn, a net register or energy
out of other words. A power out whose name differs from a power
drawn's of the device only by words of direction, as the totals above
("Power Consumed" and "Power Produced"), is that part's power returned,
both given as positive numbers: the part's power is drawn less returned,
sent when either changes, each one's last value held, and nothing until
both have been heard once.

**A home battery.** A device that gives a battery's percentage (`battery`,
%) and a battery's charge or discharge has a part of its own for the
battery, labelled as the percentage is: `energy_storage`'s `level` from
the percentage, `energy_meter`'s `imported` from the charge and
`exported` from the discharge (the first of each), and its power from a
power whose name names the battery (as the device signs it, positive
while it charges, or from a charge power and a discharge power, the charge
less the discharge); a battery's energy out or power out ("Battery Energy
Out", "Battery Power Out") is its discharge. `energy_storage`'s `state`
comes from that power only where the words say its way: with a charge and
a discharge power, `charging` above zero, `discharging` below, `idle` at
zero; with a charge power alone `charging` while it is above zero and with
a discharge power alone `discharging` while it is above zero, no state
otherwise; a signed power gives no state. The part has no kind. The core counts no part with
`energy_storage` as the home's use.

**OpenDTU.** A device whose maker is "OpenDTU" is read by the shape OpenDTU
gives its configs. An inverter (a model other than "OpenDTU", with
sensors whose config topic is `…/dtu_<serial>/ch<N>_<field>/config`,
reached through the DTU by `via_device` or not, as older OpenDTU releases,
up to at least v23.9, announce it) is
a `solar_inverter`, its sensors read by OpenDTU's own ids of them
(`ch<N>_<field>`: channel 0 the inverter's AC side, 1, 2… its DC inputs)
rather than by the words of their names, and placed before its buttons,
numbers and binary sensors: its AC power (`ch0_Power`, W) is the main
part's power with its sign turned, below zero while it produces; its
lifetime yield (`ch0_YieldTotal`, kWh) the main part's `exported`, with no
`imported`; its AC voltage and current and its temperature
(`ch0_Temperature`) the main part's, the day's highest temperature
(`ch0_MaxTemperature`) a reading; each DC input, a panel string, a part
`pv1`, `pv2`… labelled `CH1`, `CH2`… with readings (`reading`) of its
power, above zero while it produces, its voltage and its current
(announced when OpenDTU's setting for individual panels is on), never a
power measured or an energy meter: what the panels produced is the
inverter's `exported`. An input's
day's yield, its total and its irradiation are not mapped, so that every
input of a four- or six-input inverter finds a part. Its day's yield
(`ch0_YieldDay`, Wh), its DC power (`ch0_PowerDC`), its efficiency and the
rest are what any sensor is, a reading at most. The DTU's own device
(maker and model "OpenDTU") sums its inverters, and OpenDTU-OnBattery's
devices (a battery, a solar charger, the power limiter) sit behind them,
whose AC yield counts their energy once: their totals and powers ("Yield
Total", "Yield Day", "AC Power", "Charged Energy", "Panel yield total")
are readings only, never an `energy_meter` or a part's power, and these
devices have no kind; a battery's level is its `battery` level, shown
while its flows are counted at the inverters. Their voltages, currents
and health values (the Wi-Fi signal, the temperature, the uptime) are read
as any device's. AhoyDTU announces
another shape (its maker "Hoymiles", fields such as `P_AC`) and is read as
any other device.

Each energy is counted once. Among a device's sensors of each way (energy
drawn, energy out, a battery's charge, its discharge), read by their names
(or own ids), a phase's total (`L1`, `L2`, `L3`, "Faza
L1", "Phase A", B, C, "Fase R", S, T) or a tariff's (`Tariff 1`, `T2`, `HT`, a day or a night) beside a
total of the whole with the same other words ("Total energy" beside "Energy
L1", "Afname totaal" beside "Afname dag") is a reading and the whole the
meter; without such a total each phase and each tariff is a meter. A total
that names more than one phase ("Energy L1-L3", "Summe L1+L2+L3") is a total
of the whole. Two totals whose words differ only by words of the whole
("Total", "Gesamt") are one energy: the one with such a word is the meter,
the other a reading. A total with words of its own ("Dryer energy", a
separate circuit) is a meter of its own, beside phases or not. Words that
tell no energy from another (energy, kWh, import, consumed, active and the
like) are passed over. A meter stays one: when an added device's program
later announces a total beside the totals it counted ("Energy total"
beside the phases counted, "Total Energy" beside "Energy"), its meters go
on reading the topics they read, the new total is a reading of its own,
and phases that come with it are counted with the others. A meter stays
on its topic while that topic exists and is still taken as energy of its
way;
a change of these words can move a meter of a device added before it, and
a device keeps its plan when a new plan would drop one of its parts. A
device removed and added again is laid out afresh.

Left out and named, with the reason, when the device is added: a `number`
whose `min`, `max` or `step` is not a number, whose lowest is not below its
highest or whose step is not above zero; a `select` without options, with
more than 64 options or with an option empty or longer than 64 characters;
a `text` in the mode `password` (its value would be shown and kept in the
history) or whose longest is under one character; a `number`, `select`,
`text`, `button` or `switch` without a command topic; a `scene`, an
`update` and every other component; a sensor of the category `config`.
The abbreviations `ops` (`options`), `pl_prs` (`payload_press`) and
`ptrn` (`pattern`) are written out with the rest. A part of an entity's own
takes its key made plain, 32 characters at most; when two entities of a
device come to one id that way, the second gets `_2`, the third `_3`.

Availability is a config's `availability_topic` or `availability` list, each
with its `payload_available` and `payload_not_available` (`online` and
`offline` unless set) and its template, combined as its
`availability_mode` says: the latest (the format's default), all or any.

### Templates

A config's templates pull a value out of a message. The common forms are
compiled to a path when the config is read, so most messages never touch a
template engine: `{{ value }}`, `{{ value_json.x }}`, `value_json.x.y`,
`value_json['x']`, `value_json[0]`, with the filters `float`, `int`,
`round(n)`, `lower`, `upper`, `default(v)` and `is_defined`. The rest run in
HomeSM's own small Jinja, the part of Jinja that discovery configs use:
text, `{{ }}`, `{% if %}`, `{% elif %}`, `{% else %}`, `{% for %}` (with its
`else`), `{% set %}`, comments and the whitespace marks; numbers, strings,
`true`, `false`, `none`, lists and maps (`{0: 'off', 1: 'on'}[value_json.x]`),
`.name` and `[i]`, `+ - * / // % **`, `~`, comparisons, `in`, `not in`,
`and`, `or`, `not`, `a if b else c`, the tests `defined`, `undefined`,
`none`, `number`, `integer`, `float`, `string`, `mapping`, `sequence`,
`boolean`, `true` and `false`; the filters `float`, `int`, `round` (with
`floor` and `ceil`), `abs`, `multiply`, `lower`, `upper`, `capitalize`,
`title`, `trim`, `string`, `replace`, `default` (`d`), `is_defined`, `bool`,
`length` (`count`), `first`, `last`, `join`, `list`, `tojson` and
`from_json`; and the functions `float`, `int`, `bool`, `iif`, `min`, `max`
and `range` (of at most 1,000). A template may take 20,000 steps, nest 48
deep, join 200 operators, filters and fields in one expression, be 4 KiB
long and write 16 KiB; every KiB a value holds while it is worked out is a
step too; a value keeps at most 255 characters.
The format's own template functions (`states()`, `as_timestamp()`), macros
and `{% raw %}` are not there. A template that fails, or a path missing from a message
that carries other values on the same topic, gives no value; one that the
engine cannot run is written in the module's log once, and that value is
not read while the rest of the device works. A command's template gets its
value as `value`.

### Commands

`onoff`, `level`, `color_temperature`, `color`, `window_covering`, `lock`,
`thermostat` (setpoint and mode), `fan` (speed and mode), `number`,
`choice`, `text` and `push_button` commands go to the command topics the
configs name, never retained, in the device's own scale and words, through
a command template when the config has one. A toggle is sent as on or off:
off when the device is known to be on.

- **`number`**: `set_value` is put on the step counted from the lowest,
  kept within the range and sent with at most six decimals (`21.5`, a whole
  number as `22`; from 10^15 on, as it is). `increment` and `decrement` are worked out here, from
  the last value the device reported, by `by` or else its step, and sent as
  `set_value`; while no value has been reported they are refused with 1006.
- **`choice`**: `choose` sends the option as it is.
- **`text`**: `set_text` sends the text as it is; a text longer than the
  part's `max` is refused with 1003.
- **`push_button`**: `press` sends the button's payload. Once it is handed
  to the MQTT connection the module reports the event `pressed` and
  `last_pressed` as now, and the outcome is `sent`. `sent` says no more
  than that: at QoS 0 nothing tells that the program got it, and a
  connection too busy to take it drops it with a line in the module's log.

A command is `confirmed` when the device's state shows it before the
deadline, `sent` when its config names no state for it, `unknown` after the
deadline, `failed` while the device is offline or the broker is not
connected.

## Reachability

A device is `offline` while its bridge's state is `offline`, or while the
broker has been away for 60 s, or while no broker is set; otherwise as its
own availability topic says (`{"state": "online"}`, or the plain word) when
the bridge publishes one, and otherwise `online` once its state was heard.
The broker going away for less than a minute changes nothing a person sees.

## Its file

`devices.json` (format 1), readable by the module's user only, as it may
hold a broker's password: the broker, and each device's id, its bridge's
base topic, its IEEE address, its name there, its maker, model and model id,
and its plan. A file of another format is an error: the module then answers
with that reason and changes nothing.

## Health

`ok` with the number of devices ("1 device" for one, "N devices"
otherwise) and each bridge with its version ("3 devices; bridges:
zigbee2mqtt (Zigbee2MQTT 2.6.1)"), and each device
whose program announces another set of components or commands to other
topics, by its name with the line its "left out" holds; `degraded` with the
reason while the broker cannot be reached, a bridge is offline or the file
cannot be read. Its network `mqtt` is `starting`, `running` or `failed`
with the broker's reason.

## Limits

| Limit | Value |
|---|---|
| Devices | 500 |
| Bridges | 8 |
| Parts of a device | 32, of them 16 buttons of a remote |
| Packet | 8 MiB (a bridge's list); 256 KiB for every other message |
| Commands waiting for their state, per device | 16 |
| Properties in one `/get` | 8 |
| Broker away before devices are offline | 60 s |
| Configs kept; entities of a device read | 2,000 of 64 KiB each; 48 |
| Options of a `select`; characters of one option | 64; 64 |
| Characters of a `text` | 255, or its `max` when smaller |
| Decimals of a number sent | 6 |

## How it is verified

| What | On what |
|---|---|
| Exposes into parts, capabilities, limits and kinds: a temperature and humidity sensor with battery, voltage in mV and link quality; a colour bulb with brightness, colour temperature and xy colour; a door sensor (open is not in contact); a remote with presses before and after the button's name and words that are no press; a radiator valve with its modes, a flow temperature and a water total as readings, a setting left out; a gas counter's `gas` in m³ a gas meter on `gas`; a water meter's `water_consumed` in m³ and `flow_rate` in m³/h, and a valve's in litres and L/h, a water meter on `water`, the month's, the day's and the reverse water readings; a watering valve's last watering and a heat meter's water readings; a valve's total beside settings of irrigation a water meter, its last watering a reading, the device its switch; a meter interface's energy, gas and water each on its part, its flow a reading; a bidirectional meter whose `produced_energy` is the `exported` of the part whose `energy` alone is counted, its power as the device signs it, and another maker's `energy_produced` the same with its channel's shares as readings; a two-clamp meter's energy produced per channel each a part of its own with `exported` alone, none of it counted as use; a meter's tariffs of energy produced and a three-channel meter's reverse energy beside their total as readings; ids, identifiers and what is offered; °F | unit tests (`src/z2m.rs`) |
| A toggle sent as off when on, `TOGGLE` when the state is unknown, a command the part does not have refused; the file round trip for this user only | unit tests |
| Discovery configs: abbreviations and `~` written out, a device's `~` in its components; a boiler of ebusd's with a flow temperature, hours run (a total), a status text and a flame without a class as readings beside its room temperature; a JSON light read and commanded (brightness to 255, mireds); a thermostat with its modes, limits and a defrosting action, a blind on 0–99, a lock; triggers and an event as button presses; a device's config with its components; Zigbee2MQTT's configs skipped; a config cleared; a number with its range and step and one with the defaults, a select with a state not among its options, a text capped at 255, a button and a restart button with their payloads; each kind of component that cannot be served left out with its reason (a select with an empty option, a text whose longest is 0 or a word, a number's unit named); `nan`, `inf` and `1e999` not read; an option with a space before it read as it came; a text keeping its spaces and cut at its own longest; a huge number sent as it is and one that is not finite never; two keys that are one id once shortened on two parts; configs under one node kept apart from a device announced under another that names its identifier; a number put on its step within its range, a huge range never infinite; energy drawn `imported` and energy out `exported`, counted once: an import total and its export on one part, a feed-in that pairs with none a part of its own with `exported` alone, a `total` a net register, a day's and a yesterday's count, a total with a last reset (both abbreviations); a `total` and a `total_increasing` with energy out and without, the `total`s net registers, the first announced on `main`; a `total` with a power, energy out beside it a part of its own, a day's count, a last reset and heat readings, the net meter kept on a new plan; the four pairs of names that differ by words of direction; a grid pair with a solar yield and its power beside it, the sun's power below zero on the yield's part and the grid's as signed; a power drawn less a power returned, nothing sent until both were heard, the plan kept and read back; a home battery with its percentage, a charge and a discharge power giving its state, its charge and discharge beside a grid import, and without its percentage its totals readings; and a three-phase meter with a total of the whole and without, with a total that names its phases ("Energy L1-L3", "Summe L1-L3"), and beside another circuit; day and night tariffs, alone and beside their total; a total announced after the device was added beside its phases, its energy and its tariffs, the meters reading what they read; rooms with words of a period inside their names, fridges whose names hold a word of energy made, energy made and counts of a day in Portuguese and French; a plug's energy and its total, and a battery's charge and discharge; a heat meter's and a gas meter's energy in kWh on `heat`, `heat_2` and `gas` beside a heat pump's draw; gas in m³, ft³ and CCF with its flow, the device a gas meter; water in litres and in gallons on `water` and `water_2` with the water's temperature; heat in MJ with its power and its supply and return temperatures beside gas in MJ and electricity, only the electricity counted; a gas total that may go down, a day's gas, a flow beside gas and water whose name names neither and a heat pump's power, none of them a gas, water or heat meter; an unnamed volume and a total volume beside heat on the heat meter, a "Water meter" beside it on the water meter; HeishaMon's heat power consumption the pump's power and its production the heat meter's; "Water" beside "Water total" and "Heat energy" beside "Heat energy total" one meter and a reading each; a flow named for water beside a gas meter a reading, an unnamed one the gas meter's; a meter announced later before another, the other keeping its part on a new plan; a switch with a water meter a `switch`; a second volume of a heat meter a reading; and heat or gas beside an appliance, energy received from the grid and a socket's output drawn; a grid import under a node named for solar panels, a unique id whose MAC address holds "feed" and a sensor without a name, read by their own names and ids | unit tests (`src/ha.rs`, `src/discovered.rs`) |
| Templates: the common forms compiled and rendered (paths, indexes, `round`, `lower`, `default`, `int`, a missing path, `is_defined`); a value map and an `if` in the engine; a loop past the step budget stopped; a broken template; command templates | unit tests (`src/template.rs`) |
| HomeSM's own Jinja: what real configs write (Z-Wave JS UI's value maps, OpenMQTTGateway's `is defined`, rtl_433's arithmetic, `iif`, nested paths, `join`, `length`, negative indexes, the whitespace marks, `set`, `for` and its `else`, `~`, `tojson`, comments) and how Jinja writes numbers, `None` and `True`; what fails giving nothing (a path below a missing one, `is_defined`, division by zero, an unknown function or filter, an unclosed tag or string, a `range` too long, a macro); its step budget, nesting and size limits | unit tests (`src/jinja.rs`) |
| Devices announced in the discovery format, against mqttsm: a plug of ESPHome's (one config for the device: a switch, a power sensor, a setting) and a sensor of OpenMQTTGateway's whose template runs in the engine, listed with their names, programs and the topics HomeSM will publish to, without Zigbee2MQTT's config, all added, an update named as not placed; the plug's kind, maker and identifier; values read through templates; a command confirmed by the plug's state; its availability topic offline | `tests/e2e.rs` |
| The guide's program ([adding-your-own.md](../adding-your-own.md#a-program-that-announces-its-devices)), with exactly the messages of `contracts/examples/programs/greenhouse.py`, read from that file and its announcement sent as `json.dumps` writes it: the program logs in over TCP with the account "A program of my own" makes, with its last will; its device listed under its own name only (its announcement under another name dropped by the broker) with the five topics HomeSM will publish to, added with every component placed; another program's account announcing the greenhouse's identifier under its own name, with a button to `zigbee2mqtt/front_door/set`: listed as a device of its own with that topic, and the greenhouse's parts and name unchanged; its parts, limits, label and last_pressed; every state read; the pump turned on, the target set to 21.3 and sent as 21.5, raised by its step and sent as 22, the mode chosen, the note set, each confirmed by the state the program publishes again; the button pressed, sent as PRESS, the event pressed and last_pressed; a choice without its option and a text of 101 characters refused (1003); the other program's number raised before it reported a value refused (1006); another set announced, every part kept and the health saying so, then its own set again and the line gone; the button announced to another topic, not taken, the health saying so and a press still sent to the topic shown, then the line gone; the program's connection ending without a DISCONNECT and its will taking it offline | `tests/e2e.rs` |
| The whole module as the core sees it, against a Zigbee2MQTT bridge played on HomeSM's own broker (mqttsm on a socket) by HomeSM's own MQTT client: `add` refused before a broker is set; HomeSM's broker set; the bridge's three devices listed without its coordinator, with "All 3 new devices", and its version in the health; all three added, a setting named as not placed; the plug's kind, maker, model, name and identifier; its state asked with `/get` and its energy read in Wh; a command confirmed by the state; a toggle sent as off; a command the part does not have refused (1002); a sensor's temperature; a remote's double press with its count; a device's own availability offline; the plug renamed at the bridge and followed under its new name; the bridge offline taking its devices offline, a command then failing, the health degraded; a removal, and a restart that keeps the devices with their plans | `tests/e2e.rs` |

It has not run against a real Zigbee2MQTT bridge. The guide's
`greenhouse.py` has run with paho-mqtt 2 in a container of its own against a
core with HomeSM's broker, and was added and commanded there in the app; no
other real program that announces in the discovery format has. The exposes and configs in the tests
are written from Zigbee2MQTT's documentation, the discovery format's
documentation and the programs' published configs.

## What it does not cover

- **Tasmota's discovery**: the Tasmota module adds Tasmota devices.
- **Another discovery prefix** than `homeassistant`, a light's `template`
  schema, and in templates the format's own functions (`states()`,
  `as_timestamp()`), macros and the parts of Jinja discovery configs do not
  use.
- **A device's settings** (settable exposes with no capability), groups,
  scenes, OTA updates and the bridge's own requests (pairing, removing a
  device from the network): those are done at Zigbee2MQTT.
- **A base topic of more than one level** (`home/zigbee`), and MQTT over
  TLS to another broker.
