# The simulated module

The module `sim` simulates the devices of a home. It is a role of the
HomeSM executable (`homesm module sim`) and speaks the full
[module protocol](../contracts/module-protocol.md) like any device module:
inventory, readings with their quality and cause, events, commands with
their outcome, set-up conversations, diagnostics, firmware updates, a
device whose firmware is too old, networks stopped and started, removal,
backup. The
core, the rules and the UI are tested against it, a person can try HomeSM
with it before any device is bought, and the measurements of the core at
400 and 2,000 values run on it.

## Starting it

The core starts it like any module, with its own data folder
(`<data>/modules/sim/`). By hand:

```text
homesm module sim --endpoint <socket or pipe> --data <folder> [--memory-mib <n>]
```

Without a home file it has no devices. The set-up flow `demo` writes a
ready home; `add` adds one device at a time; or the file is written by
hand before the start.

## Its files

| File | Holds |
|---|---|
| `home.yaml` | the devices and how each one behaves (format 1, below). The module writes it when a set-up flow or a removal changes the list, and when it gives a device an id or writes when its households were made; comments are not kept |
| `state.json` | the values that last across restarts: on/off, levels, colours, effects and scenes, door and leak states, positions of coverings and valves, setpoints and modes, the temperature of heated rooms, lock, alarm and player states, volumes, the totals of energy, gas, water and heat, battery levels; never where a radar's people, a tracker or a car are. Written every 5 minutes when something changed, before a backup and at shutdown. Deleting it starts every value from the file again. What a household or a plan leads is not read from it: it is as the clock has it |
| the cameras' pictures | the JPEG files that `pictures` and `occasions` in `home.yaml` name, by their path in the data folder; the module only reads them |

Work a restart cuts short ends at the start: a covering or a valve stops
where it was, an alarm panel that was arming is disarmed, a siren is
silent, a robot vacuum is on its dock.

A home file that cannot be read leaves the module running without devices.
Its health is `degraded` with the reason (the file, the device and what is
wrong), the set-up flows that would change devices answer with an error
step, and the file is not touched until it is fixed and the module
restarted.

`backup` copies both files.

## The home file

```yaml
format: 1
place: {latitude: 51.51, longitude: -0.13}   # for the sun and the time of day
seed: 7                                      # optional: the same random values every run
devices:
  - id: hall_lamp
    type: white_lamp
    label: Hall lamp
    room: Hall
  - id: desk_lamp
    type: color_lamp
    label: Desk lamp
    answer: sent          # confirmed (default), sent, failed or none
    delay_ms: 400         # how long it takes to answer (default 150)
    kelvin: [2700, 5000]
  - type: climate_sensor  # no id: the module gives it one from the label
    label: Cellar
    values:
      temperature_measurement.temperature:
        daily: {min: 9, max: 12, peak_hour: 17}
        report_s: 300
      humidity_measurement.humidity: {walk: {min: 70, max: 85, step: 0.5}}
      battery.level: {constant: 12}
generate: {climate_sensors: 100, report_s: 60}
```

| Field | What it holds |
|---|---|
| `format` | 1 |
| `place` | latitude and longitude of the home; London (51.51, -0.13) when left out |
| `time_zone` | the time zone of `times`, an IANA name; left out, the household's, and UTC without one |
| `house` | the households the devices are in ([Households](#households)) |
| `command_holds_s` | how long a change by a person or a scene stays where a household or a plan leads, 1 to 86,400 seconds, default 900 |
| `seed` | a number that makes the random behaviours repeat from run to run |
| `zigbee` | the simulated Zigbee network once it is set up: `radio` (`smhub`, `ultima` or `usb`) and `channel` (11 to 26) ([Networks](#networks)) |
| `zigbee2` | the second simulated Zigbee network, on another radio than `zigbee`'s, in the same form |
| `bluetooth` | what listens for simulated Bluetooth devices: `adapter`, `hub_proxy`, `proxy` |
| `stopped` | the networks a person stopped (`zigbee`, `zigbee2`, `bluetooth`), which stay stopped until they are started ([Networks](#networks)) |
| `devices` | the devices, each as below |
| `generate` | sensors made by number, for measurements: `climate_sensors` (how many), `report_s` (default 60), `rooms` (spread over "Room 1" to "Room N"), `removed` (generated ids that were removed) |

A device:

| Field | What it holds |
|---|---|
| `id` | its id within the module: lower-case letters, digits and `_`, starting with a letter, at most 40; `gen_` is kept for generated sensors. Left out, the module makes one from the label (`Desk lamp` gives `desk_lamp`, then `desk_lamp_2`) and writes it to the file |
| `type` | one of the types below |
| `label` | the device's own name, at most 60 characters, reported as the label of its main part, and by a device that looks ahead, which has a part for each hour and day, as `suggested_name`; the core takes it as the first name |
| `room` | a room the module suggests to the core (`suggested_room`), at most 100 characters |
| `answer` | how commands are answered: `confirmed` (default), `sent`, `failed`, `none` |
| `delay_ms` | how long the device takes to answer, default 150, at most 60,000 |
| `buttons` | a remote's buttons, 1 to 4 (default 2) |
| `kelvin` | a lamp's white range, `[warmest, coolest]` |
| `effects`, `scenes` | an LED strip's effects (the first means no effect) and stored scenes, 1 to 100 names each |
| `power_w`, `standby_w` | a plug's power when on (default 60) and off (default 0.3), in watts; in a household `power_w` is also what a water heater (default 2,000) and a dehumidifier use |
| `travel_s` | seconds a covering or a valve takes from closed to open (defaults in the table of types) |
| `exit_delay_s` | seconds an alarm panel takes from arming to armed, default 30 |
| `clean_min` | minutes a robot vacuum cleans before it returns, default 4 |
| `jam_chance` | how often a lock jams when it moves, 0 to 1, default 0 |
| `titles` | a speaker's or media player's tracks, or a TV's channels, 1 to 100 names |
| `songs` | the tracks with who made them, in place of `titles`: 1 to 100, each a `title` and, if wanted, `artist` and `album`; the player then reports those too |
| `replies` | what a language model answers ([Prepared answers](#prepared-answers)) |
| `rooms` | the rooms on a robot vacuum's map, 1 to 40 names without a comma: it then cleans rooms by name and sets its suction |
| `who` | who carries a phone, tag or tracker or drives a car, `eva`, `mark`, `mia`, `leo`, `vera`, `tom` or `car` ([People and the car](#people-and-the-car)) |
| `senses` | when a sensor of motion, people or air in a household has someone near: `up` (default), while someone is there and awake; `asleep`, a bedroom's; `home`, while anyone is there |
| `pictures`, `occasions` | the pictures a camera or doorbell takes ([Cameras' pictures](#cameras-pictures)) |
| `values` | how each value behaves, by `capability.value`: at most one behaviour, a `start` value and `report_s`; a radar's people walk by themselves and take none; where a car or a tracker is takes one like any number, and is never kept |
| `network` | how it is connected: on a simulated network, `zigbee`, `zigbee2` or `bluetooth`; on one that is only shown, `zwave`, `thread`, `matter` or `lan` (the home network, Wi-Fi or cable); or `service`, what an online service has or reaches ([Networks](#networks)) |
| `firmware` | its firmware, so that updates can be tried: `version`, the version it runs; `update`, the version a check finds; `outcome`, `works` (default) or `fails` ([Firmware updates](#firmware-updates)) |

What a value's entry leaves out keeps the type's default. `report_s` is the
time between reports of the same value, as real sensors repeat their value;
0 reports changes only. A value that is not a value of the device type, a
behaviour that does not fit the value's type, or a number that is not a
number (`.nan`, `.inf`) make the file unreadable.

## Behaviours

| Behaviour | Fields | The value |
|---|---|---|
| `constant` | the value | stays, changed only by commands, events and faults |
| `step` | `values`, `every_s` | moves to the next of `values` every `every_s` seconds, round and round |
| `daily` | `min`, `max`, `peak_hour` (default 15) | follows the time of day: `max` at the peak (solar time at `place`), `min` twelve hours away, with a little noise |
| `walk` | `min`, `max`, `step` | moves by at most `step` at each report, inside the bounds |
| `motion` | `per_hour`, `hold_s` (default `[60, 120]`) | motion at random, `per_hour` times an hour on average; occupied clears after a time between the two bounds without motion |
| `sun` | `max` | light that follows the sun's elevation at `place`: dark at night, dim at dusk, up to `max` lux. In a household it follows the sun of its weather, dimmer behind clouds: `max` lux when that gives 800 W/m² |
| `drain` | `per_day` | a battery that loses `per_day` percent a day |
| `times` | a list of changes, at most 24 | changes at times of the day ([below](#times-of-the-day)) |

Some values follow others and have no behaviour of their own unless one
is given:

- a plug's power follows its on/off state (`power_w` when on, with a little
  noise, `standby_w` when off); the energy of a plug or a meter grows from
  its power, a power into it as energy used (`imported`) and a power below
  zero, out of it, as energy given out (`exported`); a gas, water or heat
  meter's volume grows from its flow, and its heat from its heat power; a
  meter's current is its power over its voltage;
- a battery's low flag is set below 15 %;
- the rooms of a household in the season it does not heat (`house:`; from
  the end of May to the middle of September, and on mild days before and
  after): 20 to 25 °C by the days outside in place of the file's range;
  a thermostat that heats is off until the season for it begins again, and
  none heats to a target of 23 °C or less, whatever someone sets;
- the room temperature of a radiator valve, thermostat, heat pump or air
  conditioner rises or falls at the device's rate while it heats or cools,
  and drifts towards the room's own temperature over the day otherwise
  (half way in about 1.4 hours); what the device is doing (`action`)
  follows its mode, setpoint and the room, with 0.3 °C of slack before it
  starts again;
- an air purifier's fine particles fall towards 3 µg/m³ while it runs, the
  faster the higher its speed, and rise towards 18 µg/m³ when it is off;
- an air quality sensor's carbon dioxide settles at about 800 ppm in the
  morning, 450 during the day, 1,150 in the evening and 950 at night (solar
  time at `place`); its coarse particles are 1.35 times the fine ones;
- the air quality level is the worst of carbon dioxide (good below 800 ppm,
  then 1,000, 1,400, 2,000, 5,000), fine particles (10, 25, 50, 75, 150
  µg/m³) and organic compounds (0.3, 0.5, 1, 3, 10 ppm);
- a robot vacuum's battery loses 3 % a minute while it cleans and 1 % while
  it returns, and gains 2 % a minute on its dock.

Every timer is exact: the module sleeps until the next one is due. The
first reports of each value are spread over its interval, so that many
sensors do not report at the same moment.

### Times of the day

```yaml
- id: living_ceiling
  type: white_lamp
  values:
    onoff.on:
      times:
        - {at: "sunset-00:15", to: true, on: up, jitter_min: 9}
        - {at: good_night, to: false}
- id: front_door
  type: contact_sensor
  values:
    contact.open: {times: [{at: back, to: true, for_s: 12}]}
```

| Field | What it holds |
|---|---|
| `at` | `18:30`, `sunrise`, `sunset`, or a moment of the household's day, each with an offset if wanted (`dinner-00:20`) |
| `to` | the value |
| `on` | the days it is for and how it is at that time: `mon` to `sun`, `school`, `no_school`, `work`, `free`, `up` (someone is there and awake), `empty` (nobody is there), `dark`, `dry` (no rain or snow in the hour from then), `winter` (October to March), `summer` (May to September); a comma is "or", a plus "and" (`"work+dark,sat"`). Every day when left out |
| `jitter_min` | how many minutes earlier or later at most, 0 to 240, another number each day; two values with the same written time keep together |
| `for_s` | seconds until the value goes back to what it was before, at most 86,400 |

The moments are `wake`, `breakfast`, `leave` (the first goes to work), `noon`
(lunch on a working day, when someone is home for it), `home` (they are back
from work), `dinner`, `story`, `tv`, `tv_end`, `film` (a television evening
with a film), `good_night`, and, each time it happens, `out` and `back`
(someone passes the door), `car_out` and `car_back`, `washer` and `dryer`
(that machine begins), `empties` (the last of those who live there leaves),
and `cleans` and `cleaned` (a cleaner comes to the house while none of them is
there, and goes). The lamps of the rooms people sit in have moments of their
own, for as long as it is dark and someone is there and awake: `living_lit`
and `living_unlit`, and the same of `reading`, `kitchen`, `counter`,
`children` and `desk`. A device in no household has the clock and the sun
alone.

The plan is a function of the clock: a module started at any time shows
what it would have shown had it run all day. A blind travels to its new
position, a player plays, a vacuum goes out, as after a command. A value a
person or a scene changed stays for `command_holds_s`, then the plan leads
again; what a rule changed stays until the plan's next time.

## Households

With `house` the devices show one house instead of each its own: powers
that add up to the grid's meter, machines that run their programs, people
who live a day. The figures come from the crate `homesm-house`, a model
that says for any time what every part of a household does; the file says
which device is what.

```yaml
house:
  made: 2026-12-30T09:12:00.000Z      # written by the module at its first start
  homes:
    family: {roles: {kitchen_kettle: kettle, garden_climate: outdoor}}
    flat: {prefix: gm_}
```

| Field | What it holds |
|---|---|
| `made` | when the households were made, RFC 3339: their totals and their yesterday are counted from here. Left out, the module writes the time of its first start |
| `homes` | by kind, `family`, `flat`, `cabin` or `studio` |
| `prefix` | what the ids of its devices begin with; one home can be without a prefix and has every device the others do not have |
| `roles` | what a device is whose type does not say it, by its id: `kettle`, `amplifier` (plugs that go on and off with it), `desk`, `desk_two`, `freezer`, `fridge`, `tv` (plugs that stay on), `coffee`, `outdoor` (a sensor outside), `garden_water` (a valve) |

What each type shows in a household:

- **Meters, inverter, battery, charger, heat pump, heat and water meter,
  water temperature, plugs with a role:** the powers of one instant, read
  together every 10 seconds, so that grid = home use − sun − battery at
  every moment. A power, and the water's flow, is told as it changes and
  again after 30 to 50 seconds without a change, each device by its own
  number of seconds, for the energy page takes a power it did not hear for
  a minute as no longer known. The totals go on from the model's own: they
  never go back, also over a restart.
- **Washer, dryer, dishwasher:** idle until the household starts them,
  then `running` with program, phase, progress and end, `finished` until
  someone empties them. Oven, cooktop, hood, coffee maker and TV are on
  when the household uses them. In a household these and the fridge have
  an energy meter.
- **Weather and solar forecast:** the model's weather, now, for 12 hours
  and for 7 days, and what the roof gives now, for 48 hours, today and
  tomorrow, a few percent beside what it will be. They change at each
  quarter hour.
- **Sensors:** one with the role `outdoor` shows the weather outside;
  motion, people and air follow `senses`; the cabin's rooms are kept from
  freezing and warm when they are there.
- **A load of its own:** the water heater, a dehumidifier and a plug
  without a role are off until someone, or a rule, switches them on, and
  stay as they were left. What they use while on (`power_w`) comes on top
  on the home's and the grid's meter at once, so that a surplus of the sun
  is smaller by it. The totals leave it out.
- **A device switched otherwise:** a charger, plug or machine a person or
  a scene switched stays so for `command_holds_s`, and what it uses is on
  the grid's meter meanwhile. A device that takes another's place
  (`device.replaced`) has its role from then on.

### People and the car

A device with `who` tells where that person is by the household's day: at
work, at school, on the way there along streets, at a friend's, at home. A
phone and a tag report `present` and the place, a tracker the place, the
car also its charge, its range, its lock and whether it is plugged in. The
place is told every 10 minutes at rest and every minute on the way. The
places lie around the model's home, 51.5100, -0.1300.

### Prepared answers

An `ai_model` answers with its question's first characters, or, with
`replies`, with texts of the home file:

```yaml
- id: assistant
  type: ai_model
  replies:
    - asked: [kitchen panel, today]
      say:
        - "Good morning! Today brings {weather} and about {high}."
        - "A new day. Outside: {weather}, between {low} and {high}."
    - say: ["I only have a few prepared answers."]
```

A group is for the questions that have all of its words `asked` in them, one
or two, in any case; the first that fits answers. The last group can be
without `asked`: it has every other question. Without such a group, a
question that fits none is answered with its first characters. The texts of
a group are taken in turn, one for each question, the first after a start
by the day, so that a home made anew each day does not begin with the same
one. `{high}`, `{low}` (whole degrees) and `{weather}` (what the sky does,
in words that follow "today brings": `light snow`) are today's figures of
the household's `weather` device; they need `house` in the file. At most 16
groups, 40 texts in each, 400 characters in a text and 40 in a word.

### Cameras' pictures

```yaml
- id: doorbell
  type: doorbell
  pictures: {day: cameras/door.jpg, night: cameras/door-night.jpg,
             winter_day: cameras/door-snow.jpg}
  occasions:
    vera: {day: cameras/door-vera.jpg, visit: vera}
    parcel: {day: cameras/door-parcel.jpg}
```

A `snapshot` gives the picture for the light (night when the sun is more
than 3° below the horizon) and the season (winter from November to March,
and at the cabin also for five days after snow fell there). A picture that is missing gives way
to the nearest there is, the same light before the same season, and without
any the plain grey one is given. A picture is a JPEG file of at most 2 MiB
below the data folder; a path that leaves it is refused when the file is
read, and another file at the snapshot.

An occasion's pictures are given for 5 minutes once the `event` flow's "Its
picture shows: …" chose it, and by themselves while the person `visit` names is at
the door.

## Device types

| Type | Kind | Parts and capabilities | Values and their defaults |
|---|---|---|---|
| `color_lamp` | `light` | main: onoff, level (transition), color, color_temperature 2,200–6,500 K, identify | off, 80 %, a warm colour, 2,700 K |
| `white_lamp` | `light` | main: onoff, level (transition), color_temperature 2,200–4,000 K, identify | off, 80 %, 2,700 K |
| `dimmable_lamp` | `light` | main: onoff, level (transition), identify | off, 80 % |
| `led_strip` | `light` | main: onoff, level (transition), color, light_effect (speed; effects Solid, Rainbow, Candle, Fire 2012, Twinkle, Breathe, Wipe, Chase), stored_scenes (Evening, Film night, Party, Night light) | off, 60 %, orange, Solid at 50 %, no scene until one is recalled |
| `plug` | `plug` | main: onoff, power_measurement, energy_meter | off; power every 30 s; energy every 60 s |
| `motion_sensor` | `motion_sensor` | main: occupancy, illuminance_measurement, battery (level, low) | motion 4 times an hour, cleared after 60–120 s, the light level with each motion; light level from the sun up to 250 lx every 120 s; battery |
| `climate_sensor` | `climate_sensor` | main: temperature_measurement, humidity_measurement, battery (level, low) | 20–23 °C over the day, humidity walking in 35–55 %, both every 60 s; battery |
| `contact_sensor` | `contact_sensor` | main: contact, battery (level, low) | closed, repeated every 50 minutes; battery |
| `leak_sensor` | `leak_sensor` | main: water_leak, battery (level, low) | dry, repeated every 50 minutes; battery |
| `remote` | `remote` | main: battery (level, low); `button_1`, `button_2`…: button (multi_press, long_press). One button: main has the button too | battery; presses only on request |
| `wall_switch` | `switch` | main: onoff, button (multi_press, long_press) | off; presses only on request |
| `light_sensor` | `light_sensor` | main: illuminance_measurement, battery (level, low) | light level from the sun up to 2,000 lx every 60 s; battery |
| `power_meter` | `power_meter` | main: power_measurement (voltage, current), energy_meter | power walking in 120–3,500 W and voltage in 226–236 V, both every 10 s; current from the two; energy every 60 s |
| `home_battery` | `home_battery` | main: energy_storage (capacity, reserve, mode), energy_meter (exported), power_measurement | idle at 60 % of 10 kWh, keeping 20 % for a power cut, the mode "Self-consumption", every 10 minutes; 0 W every 60 s; 2,150 kWh charged and 1,930 kWh discharged in all, every 60 s |
| `solar_inverter` | `solar_inverter` | main: energy_meter (exported), power_measurement | producing: its power walking in −3,500 to −100 W (below zero: out of it) every 10 s; what it produced, from 4,000 to 6,000 kWh by the device's id, and its own draw of 12 kWh, every 60 s |
| `grid_meter` | `grid_meter` | main: power_measurement, energy_meter (exported) | the home's connection: its power walking in −2,000 to 4,000 W (above zero drawn, below zero returned) every 10 s; what was drawn, from 2,000 to 5,000 kWh, and what was returned, from 500 to 1,500 kWh, by the device's id, every 60 s |
| `home_meter` | `home_meter` | main: power_measurement, energy_meter | everything the home uses: its power walking in 150–3,500 W every 10 s; what it counted, from 3,000 to 6,000 kWh by the device's id, every 60 s |
| `gas_meter` | `gas_meter` | main: gas_meter (flow) | a boiler's 20 L a minute for a quarter of an hour, then none for three quarters, round and round, every 60 s; its volume, from 3,000 to 5,000 m³ by the device's id, every 5 minutes |
| `water_meter` | `water_meter` | main: water_meter (flow, temperature) | 6 L a minute for 5 minutes, then none for 55, round and round, every 60 s; its volume, from 200 to 500 m³ by the device's id, every 60 s; the water at 9–13 °C every 10 minutes |
| `heat_meter` | `heat_meter` | main: heat_meter (power, volume, supply_temperature, return_temperature, flow) | district heating: its heat power walking in 0.5–8 kW and its flow in 2–25 L/min, both every 30 s; supply at 55–70 °C and return at 35–45 °C every 60 s; 18,400 kWh of heat and 1,250 m³ of water every 5 minutes |
| `heat_pump` | `heat_pump` | main: thermostat (modes off, heat, cool, auto; 5–30 °C; action), temperature_measurement, power_measurement, energy_meter, heat_meter (power) | heat to 21 °C, 1.5 °C an hour, by itself 16.5–19.5 °C; using 300–2,500 W and giving 1–8 kW of heat, both every 10 s; 3,400 kWh used and 11,900 kWh of heat, every 60 s |
| `blind` | `blind` | main: window_covering (position, tilt, moving) | open, slats at 50 %, 10 s from closed to open |
| `curtain` | `curtain` | main: window_covering (position, moving) | open, 12.5 s |
| `shutter` | `shutter` | main: window_covering (position, moving) | open, 20 s |
| `garage_door` | `garage_door` | main: window_covering (position, moving) | closed, 20 s |
| `gate` | `gate` | main: window_covering (position, moving) | closed, 25 s |
| `radiator_valve` | `radiator_valve` | main: thermostat (modes off, heat; 5–30 °C; action), temperature_measurement, battery (level, low) | heat to 21 °C, the room from 19 °C, 3 °C an hour, by itself 16–18.5 °C over the day; battery |
| `thermostat` | `thermostat` | main: thermostat (modes off, heat, cool, auto; 5–30 °C; action), temperature_measurement, humidity_measurement | heat to 21 °C, 2 °C an hour, by itself 17–20 °C; humidity walking in 35–55 % |
| `air_conditioner` | `air_conditioner` | main: onoff, thermostat (modes off, cool, heat, auto, fan_only, dry; 16–30 °C; action), fan (speed; modes auto, low, medium, high), temperature_measurement | off, cool to 24 °C, 3 °C an hour, by itself 24–28.5 °C; fan 50 %, auto |
| `door_lock` | `lock` | main: lock, battery (level, low) | locked, repeated every hour; answers in 1.2 s; battery |
| `ceiling_fan` | `fan` | main: onoff, fan (speed; modes normal, natural, sleep) | off, 50 %, normal |
| `air_purifier` | `air_purifier` | main: onoff, fan (speed; modes auto, sleep, manual), pm25_measurement, air_quality | off, 40 %, auto; fine particles from 18 µg/m³ every 60 s |
| `air_quality_sensor` | `air_quality_sensor` | main: co2_measurement, pm25_measurement, pm10_measurement, tvoc_measurement, air_quality, temperature_measurement, humidity_measurement, pressure_measurement | carbon dioxide over the day; fine particles walking in 3–30 µg/m³; organic compounds in 0.05–0.8 ppm; 19.5–22.5 °C; humidity in 35–60 %; all every 60 s; pressure walking in 1,005–1,025 hPa every 5 minutes |
| `water_valve` | `valve` | main: valve (level) | open, 5 s from closed to open, repeated every hour |
| `smoke_alarm` | `smoke_sensor` | main: smoke, carbon_monoxide, battery (level, low) | nothing detected, repeated every 50 minutes; battery |
| `siren` | `siren` | main: siren | silent |
| `alarm_panel` | `alarm` | main: alarm_panel (event triggered) | disarmed; exit delay 30 s |
| `speaker` | `speaker` | main: media_playback (title; feature play_url), volume (muted) | stopped, 30 %; eight made-up tracks of 3.5 minutes |
| `tv` | `tv` | main: onoff, media_playback (title; feature play_url), volume (muted) | off, 20 %; six channels |
| `media_player` | `media_player` | main: onoff, media_playback (title; feature play_url), volume (muted) | off, 30 %; the speaker's tracks |
| `robot_vacuum` | `vacuum` | main: vacuum, battery (level, low) | docked, full; cleans for 4 minutes |
| `router` | `router` | main: internet_connection (external_address), data_rate | connected at 203.0.113.24; receiving and sending wander every 15 s |
| `weather` | `weather` | main: weather (temperature, humidity, wind_speed, wind_direction, pressure, precipitation, cloud_cover): the present only. In a household: `now`, `hour_1` to `hour_12`, `today`, `tomorrow`, `day_2` to `day_6` | partly cloudy, cloudy, light rain, cloudy, mostly clear, clear, a quarter of an hour each; 6–15 °C over the day; humidity, wind, its direction, pressure and cloud cover walking; no precipitation; every 10 minutes |
| `solar_forecast` | `solar_forecast` | main: solar_forecast (power). In a household: `now`, `hour_1` to `hour_48` (power, starts), `today` and `tomorrow` (energy, peak_power, peak_at; today's energy_remaining) | up to 3,500 W, following the sun; every 10 minutes |
| `power_grid` | `power_grid` | main: carbon_intensity | walking in 80–450 g/kWh, every 15 minutes |
| `electricity_price` | `power_grid` | now, hour_1 to hour_36: electricity_price (starts, currency) | the running quarter hour's price in pounds and that of each hour to the end of tomorrow, cheap at night and at noon, the same for the same seed; it moves on at every quarter hour |
| `tag` | `tag` | main: presence (distance), battery | present; the distance wanders between 0.5 and 12 m every 30 s |
| `presence_radar` | `motion_sensor` | main: occupancy; `target_1` to `target_3`: target_position (speed, field, range) | two people walk about a room of about 4.5 by 4.5 m in front of it at 0.6 to 1.1 m/s, stand for 2 to 8 s at a time, leave by a side or the far end and come back: the first within seconds of the start, for 1.5 to 4 minutes, away for 30 to 90 s; the second now and then, for 30 to 90 s, away for 2 to 7 minutes; where they are every 200 ms while it follows anyone, occupied while it does; field of view 120°, range 6 m, as an LD2450's |
| `phone` | `phone` | main: presence | present for 45 minutes, then away for 15, round and round, as a phone on the home's Wi-Fi that the `phones` module follows |
| `message_channel` | `message_channel` | main: messaging (buttons) | confirms each message at once; when it has buttons, a simulated person presses the first one and the answer comes as the event `answered`, with the message's reference |
| `message_topic` | `message_topic` | main: message_topic (feature publish) | a garage door's state: `closed`, and `open` for 10 minutes every hour; what is published becomes the message at once, confirmed |
| `radio` | `radio` | main: radio_station (codec, bitrate) | one station at `http://radio.example.org/stream.mp3`, MP3 at 128 kbit/s |
| `camera` | `camera` | main: camera (motion, person, stream, small_stream; feature snapshot) | motion 6 times an hour, cleared after 20–60 s; no person until one is seen on request; made-up stream addresses on 192.0.2.20; `snapshot` confirms with its picture, without `pictures` a plain grey JPEG of 160 × 120 (215 bytes, no metadata), served on 127.0.0.1 as the module protocol's "Pictures" says, for 10 minutes, at most 4 at once |
| `doorbell` | `doorbell` | main: camera (motion, person, stream; feature snapshot); `doorbell` (kind doorbell): button | as the camera, with one stream address and the same picture; presses only on request |
| `printer` | `printer` | main: printer, supply_level (level) | idle, "Toner low"; its toner low, between 5 and 10 %; read every 60 s |
| `calendar` | `calendar` | main: calendar | "Working from home" now and today, all day; nothing next; every hour |
| `web_value` | `web_value` | main: web_value | 21.5, as text and number, every hour; `fetch` gives it again |
| `ai_model` | `ai_model` | main: language_model | no answer yet, model "simulated", 0 of 50 questions; `ask` answers at once "A simulated answer to: " and the question's first 60 characters, or a text of its `replies`, as the command's result, and counts the question and its tokens |
| `voice` | `voice` | main: speech (voices Simulated and Slow simulated) | Simulated; `speak` confirms with a clip of silence as long as the text would take to say (0.07 s a character, 1 to 70 s), served on 127.0.0.1 for 10 minutes like the online module's clips, at most 4 at once |
| `web_service` | `web_service` | main: web_request | no answer yet; `request` answers at once with 200 and, as the command's result, a JSON body of the method, path and body it was sent |
| `command` | `command` | main: command_line (feature run) | not run yet; `run` ends at once with exit code 0 and `ran <input>` as its output, both also the command's result |
| `data_export` | `data_export` | main: data_export | `writing`, 0 lines written; it takes no commands |
| `mcp_server` | `mcp_server` | main: mcp_tools | two tools, get_forecast and list_files; it takes no commands, and the simulated AI model answers without calling them |
| `access_point` | `access_point` | main: network_clients, processor | 6 to 20 devices connected, wandering every 2 minutes; the processor busy 2 to 40 % |
| `network_switch` | `network_switch` | main: network_clients, power_measurement | 9 machines on its ports; 10 to 60 W given over Ethernet |
| `nas` | `nas` | main: storage (used, total, usage), storage_health, processor, memory (total, usage), temperature_measurement | 3.2 of 8 TB used (40 %), healthy; the processor 1 to 30 %, 1.4 of 4 GB of memory; 35 to 48 °C |
| `ups` | `ups` | main: ups (runtime, load), battery (level), power_measurement | on mains power, 10 to 40 % loaded, its battery full, 25 to 40 minutes of runtime; 60 to 180 W |
| `dns_filter` | `dns_filter` | main: onoff, dns_queries (blocked_share, response_time) | off until turned on; 18,500 lookups, 2,400 blocked (13 %), 12 ms an answer, every 5 minutes |
| `speed_test` | `speed_test` | main: speed_test (jitter) | 94 Mbit/s down, 38 up, 14 ms latency and 2 ms jitter, every hour; `run` is not simulated |
| `washer` | `washer` | main: operational_state (program, ends_at, remote_start; features remote_start, pause, stop) | idle, "Cotton" chosen, may be started from afar; `start`, `pause`, `resume` and `stop` change its state at once |
| `dryer` | `dryer` | as the washing machine | idle, "Cotton" |
| `dishwasher` | `dishwasher` | as the washing machine | idle, "Eco 50°" |
| `car` | `car` | `vehicle` with every value and the features `lock`, `charging`, `charge_limit` and `climate`: each command shows at once (locked, climate, charging at 11 kW or stopped, the charge limit) | 64 % charged and wandering, 298 km of range, plugged in, an 80 % limit, locked, 11 °C inside |
| `tracker` | `tracker` | `location` with its accuracy, and `battery` | its place wandering within about a kilometre of the home, to 5 to 25 m; a place of its own with `values` (`location.latitude`, `location.longitude`) |
| `ev_charger` | `ev_charger` | `ev_charger` with every value, a current limit of 6–16 A, the modes off, now, minpv and pv, and the features `current_limit`, `modes` and `availability`: each command shows at once (charging at 690 W per ampere of the limit, held, the limit, the mode, out of service) | a car plugged in and held, a 16 A limit, the mode pv, 1,234 kWh charged in all |
| `oven` | `oven` | main: operational_state as the washing machine, temperature_measurement | idle, "Hot air"; 21 °C, moving a little every 5 minutes |
| `cooktop` | `cooktop` | main: onoff | off |
| `hood` | `hood` | main: onoff | off |
| `fridge` | `fridge` | main: temperature_measurement, contact | 4 °C, moving between 3 and 6 °C every 5 minutes; its door closed |
| `coffee_maker` | `coffee_maker` | main: operational_state as the washing machine | idle, "Espresso" |
| `water_heater` | `water_heater` | main: onoff, temperature_measurement | off; 52 °C, moving between 45 and 60 °C |
| `humidifier` | `humidifier` | main: onoff, humidity_measurement | off; 42 %, moving between 35 and 50 % |
| `dehumidifier` | `dehumidifier` | main: onoff, humidity_measurement | off; 58 %, moving between 50 and 65 % |
| `media_server` | `media_server` | main: media_library (items) | a library of two folders, Music (Morning with two tracks, Evening with one) and Pictures (one picture), browsed with `library.browse`; its addresses point nowhere (`sim.invalid`), and a simulated player plays them as any address |

A battery starts between 60 and 100 %, the same for the same device id,
loses 0.05 % a day and reports every hour. Every device has the maker
`homesm`, a model such as "Simulated colour lamp", the model id
`sim.<type>` and an identifier `vendor` `homesm.sim:<id>`.

## The demo home

The `demo` flow adds 29 devices of a small flat, each with its room
suggested but the three of the table's last row, and writes them to the file.
It adds only what is missing: devices whose ids are taken are left out, so
running it again on a home made from a smaller demo adds the devices that home
does not have yet.

| Room | Devices (id) |
|---|---|
| Hall | Hall lamp (`hall_lamp`, white lamp), Hall motion sensor (`hall_motion`), Front door lock (`front_door_lock`), Hall smoke alarm (`hall_smoke`), Siren (`hall_siren`), Alarm (`alarm_panel`), Robot vacuum (`robot_vacuum`) |
| Living room | Living room ceiling lamp (`living_ceiling`, white lamp), TV LED strip (`living_strip`), Living room climate (`living_climate`, 20.5–22.5 °C), Balcony door (`balcony_door`), Living room blind (`living_blind`), Air purifier (`living_purifier`), Living room speaker (`living_speaker`), TV (`living_tv`), Living room presence radar (`living_radar`) |
| Kitchen | Kitchen lamp (`kitchen_lamp`, dimmable), Kettle (`kitchen_kettle`, plug, 2,000 W when on), Leak sensor under the sink (`kitchen_leak`), Main water valve (`kitchen_water_valve`) |
| Bedroom | Bedroom lamp (`bedroom_lamp`, colour lamp), Bedside remote (`bedside_remote`, two buttons), Bedroom radiator (`bedroom_radiator`, radiator valve), Bedroom air quality (`bedroom_air`), Bedroom blind (`bedroom_blind`) |
| Bathroom | Bathroom climate (`bathroom_climate`, 21–24 °C, humidity 50–78 %) |
| no room | Phone (`phone`: present for 45 minutes, then away for 15), School bag tag (`school_bag_tag`, tag: present for 20 minutes, then away for 20), to make people's sources of with `PUT /people/{id}/presence`; NAS media (`nas_media`, a media server) |

A public demo (`homesm --demo`, [running](../running.md#a-public-demo)) is
made from this home: the core turns the module on, runs this flow, and adds
rooms, people, rules and a past of its own around it.

Four of them have firmware to try updates with: the Hall lamp runs 1.2.3
and is offered 1.3.0, the Hall motion sensor runs 2.0.1 and is offered
2.1.0, the Kettle runs 1.0.4 and is offered 1.1.0, which fails, and the
Bedroom lamp runs 1.3.0 and is up to date.

## Commands

A command is checked at once against the catalogue and the part: a
command the part does not have is refused with 1002; a missing, unknown or
mistyped argument, a number outside the catalogue's range or the part's
limits (a lamp's kelvin range, a thermostat's setpoints), an option the
device does not list (an effect, a scene, a mode: a radiator valve has
only off and heat), or a transition longer than the catalogue allows, with
1003; a
deadline of 0 with 1005. Otherwise it is accepted and answered as the
device is set to answer:

| `answer` | What happens |
|---|---|
| `confirmed` | after `delay_ms` the device makes the change, the new readings are sent with the command's cause, then the outcome `confirmed` with evidence ("The simulated device reported on, level 60 %.") |
| `sent` | after `delay_ms` the change is made but not reported; outcome `sent` |
| `failed` | after `delay_ms`, outcome `failed`; nothing changes |
| `none` | no answer; outcome `unknown` at the deadline |

A device that answers after the deadline gets `unknown` at the deadline
and makes the change when it answers. A device that is offline answers
`failed`.

What the commands do:

- `turn_on`, `turn_off`, `toggle` set on/off; a plug's power follows at once.
- `set_level` sets the level and turns the light on. With a `transition`
  the level fades in steps of a tenth of the time (at least 250 ms each),
  each step reported; the outcome comes when the fade starts.
- `set_color` and `set_color_temperature` change only the colour or the
  white; on/off stays.
- `set_effect` sets the effect and, when given, its speed; `stop_effect`
  returns to the first effect.
- `recall` sets the current scene and turns the light on.
- `identify` blinks: a line in the module's log, and `confirmed`.
- `open`, `close`, `set_position` move a covering at its speed: `moving` is
  reported as `opening` or `closing`, the position every second, then
  `stopped`; the outcome comes when it starts. `stop` stops it where it
  is. `set_tilt` sets a blind's slats at once.
- A valve's `open`, `close` and `set_level` move its level the same way,
  with `state` `opening` or `closing`, then `open` or `closed`.
- `set_setpoint` and `set_mode` change a thermostat; what it does follows
  at once. An air conditioner's mode other than off turns it on, and off
  turns it off.
- `set_speed` turns a fan on when the speed is above 0; an air
  conditioner's fan mode follows the speed (low up to 33 %, medium up to
  66 %, high), and an air purifier's becomes manual. `set_mode` sets the
  mode and turns the fan on; low, medium and high set an air conditioner's
  speed to 33, 66 and 100 %, an air purifier's sleep and auto to 20 and
  40 %.
- `lock` and `unlock` move the lock after 1.2 s; with `jam_chance` it may
  jam instead: `state` is `jammed` and the outcome `failed`.
- `start` sounds a siren for its `duration` (3 minutes when left out);
  `stop` silences it.
- `arm` reports `arming`, then the mode after the exit delay; `disarm` ends
  the arming or the alarm.
- `play`, `pause`, `stop`, `next`, `previous` work a player; a speaker and
  a media player move to the next track every 3.5 minutes while they play,
  a TV stays on its channel. `play_url` plays the address: it is the title,
  and the player stays on it. A radio's `tune` reports its address again.
  Turning a TV or media player on plays, turning it off reports `off`. In a
  household a player that stops names no title any more.
  `set_volume` and `mute` set the volume.
- A robot vacuum's `start` cleans for `clean_min` minutes (after a pause,
  for the time that was left), then it returns for 30 s and docks; below
  20 % battery it does not start (`failed`). `pause` holds it where it is;
  `return_to_dock` sends it home. One with `rooms` takes `clean_rooms` with
  their names, joined with commas, and cleans for their share of
  `clean_min`; a name its map does not have is refused with 1003.
  `set_fan_speed` sets its suction.
- A camera's or a doorbell's `snapshot` confirms with the picture's
  address as its result `picture`: its own picture for the moment
  ([Cameras' pictures](#cameras-pictures)) or the plain grey one, each time
  under a new address; a camera set to fail takes none.

## Set-up flows

| Flow | Title | Steps |
|---|---|---|
| `demo` | Add a demo home | done at once: the demo home is added |
| `add` | Add a simulated device | a choice of every simulated type, then a form for the label and the room, then done |
| `event` | Make something happen | a choice of device, then of what happens: press, press twice or hold a button; motion (a new detection, as the `motion` action below); a person seen by a camera, or no one; one of a camera's occasions; open or close; water or dry; switched on or off by hand; smoke or carbon monoxide detected or cleared; a lock that jams, or is locked or unlocked by hand; the alarm going off, or disarmed at the panel; a siren silenced; a robot vacuum stuck, or put back on its dock; a covering moved by hand, a setpoint turned on the device, a player paused on the device; a temperature, humidity, light level, carbon dioxide or fine particles (a form for the number); a low or a new battery |
| `faults` | Simulate a fault | a choice: take a device offline, take it out of reach (it does not come back, not even when it is reconnected), bring it back, or bring it back without a report (it is online but reports nothing and answers no read until it reports by itself, as a plug after a power cut) (then a choice of device), make a Zigbee device leave its network (then a choice of device), make a device's firmware too old or new enough again ([Firmware too old](#firmware-too-old); then a choice of device), break a device and bring a new one (then a choice of device), a burst of 10,000 changes, lost changes (a gap), slow answers, stopping the module with an error |
| `scale` | Add many sensors for measurements | a choice: 100 sensors, 500 sensors, another number (a form for the number, the report interval and the rooms), or removing the generated sensors |
| `lines` | Paste a text of several lines | a form with one field of format `multiline` (at most 4,096 characters), as a module asks for a configuration file; then done, saying how many lines and characters arrived and with which line ends, never the text. A text without a line end, which a UI that draws one line sends, gets the form again saying that its line ends were lost |
| `reconnect` | Reconnect a device | started by the core for one device that does not answer ([below](#networks), "Reconnecting a device"): a wait, then done naming the device that answered |

A choice is answered with `{"choice": "<id>"}`; a form with its fields by
name (`{"label": "Desk lamp", "room": "Office"}`). An answer that does not
fit gets the same step again, with a line saying what is needed. A value
set in the `event` flow holds for 10 minutes before a moving behaviour
takes it over again. Device lists offer the first 100 listed devices by
label; generated sensors are not offered.

## Networks

So that "Add a device" and the Networks page can be tried with no radio,
the module simulates up to two Zigbee networks, Bluetooth listening and
devices on the home network. It says in `hello` that it connects `zigbee`, `bluetooth`
and `lan`, with the brand "Simulated devices"; the core turns it on by no
card, so it takes part only once it is turned on.

Beside these a device of the home file can be on a network that is only
shown, so that a home looks like one: `zwave` ("Simulated Z-Wave network"),
`thread`, `matter` and `lan` are in `health` while a device is on them, with
their kind and how many devices they have, and with nothing to set up,
stop, pair or map. A device with `network: service` is on none and says
`service`. In a household the networks and their radios have a home's own
names ("Zigbee network", "SMHUB radio 1 (TI CC2652P)"), without the word
simulated, and every device on a radio network has `signal`
(strength and quality), as well heard as the network's map has it, told
every 20 minutes.

| Flow | Purpose | Steps |
|---|---|---|
| `zigbee` ("Set up the simulated Zigbee network") | `network`, `zigbee` | started without a network: a choice of the radios no network runs on (a simulated SMHUB radio, SLZB-Ultima3 radio or USB stick), then done; the first network (`zigbee`) runs on channel 20, the second (`zigbee2`) on 25; with both, done at once. Started for a network (`network` `zigbee` or `zigbee2`): change its channel (a form, 11 to 26), move it to a radio no other network runs on (its devices stay paired), remove it with its devices, or leave it |
| `channel` ("Find the best Zigbee channel") | `channel`, `zigbee` | started for a network that runs (`network` `zigbee` or `zigbee2`): moves it at once to the first of channels 15, 20, 25 and 11 that the other network does not use, and is done ("The network moved to channel 15"); done at once when it is there already; an error while the network is stopped |
| `bluetooth` ("Choose what listens for simulated Bluetooth") | `network`, `bluetooth` | a choice of this machine's Bluetooth, the SMHUB's own Bluetooth proxy and a proxy in the hall; one that listens already stops |
| `bluetooth_add` ("Add a simulated Bluetooth device") | `add`, `bluetooth` | an error while nothing listens; otherwise a choice of what is heard nearby (two thermometers, a tag, a door sensor) that is not added yet, with its signal and what it reports |
| `lan` ("Add a simulated Wi-Fi device") | `add`, `lan` | a choice of what answered on the home network (an LED strip, a plug, a speaker, "already added" when it is; an old bulb whose firmware is too old, which is refused, [Firmware too old](#firmware-too-old)) and `address`, which asks for an address and adds a plug |

- **The Zigbee networks** are reported in `health` as `zigbee` and
  `zigbee2` (type `zigbee`, title "Simulated Zigbee network" for both,
  their radio, channel, devices, `pairing`, `backup`, `control`, the flows
  `zigbee` and `channel`),
  and the module offers `pairing`. A pairing window (`operation.start`,
  kind `pairing_window`) opens on the network `options.network` names, or
  on the only one; it needs a network (1006 otherwise) and the network
  named when there are two (1003), and stays open for its `duration_s`
  (180 s unless set, at most 600): 4 s after it opens a simulated device
  joins, then another every 8 s, at most three per window. On `zigbee`
  they are in turn an Aqara temperature sensor, an IKEA bulb, a Hue motion
  sensor, a Tuya plug, an Aqara door sensor and an IKEA remote; on
  `zigbee2` plugs of one model with no name of their own, as a pack of
  identical plugs joins, and first, when the network has devices, one of
  them joins again: it is offline for 3 s, as a paired device put into
  pairing mode leaves and joins again, and says when it left (`left_at`)
  and when it joined again (`joined_at`). Each has its `network` and no room.
  `operation.updated` says which joined; the window ends `done` with how
  many joined, `cancelled` on `operation.cancel`, and a new window ends
  the open one.
- **A device on a Zigbee network** has `identify` on its main part and a
  Zigbee address (`zigbee_ieee`, made from its id) beside its own
  identifier. The `faults` flow's "Make a Zigbee device leave its network"
  makes one leave (offline, with `left_at`); it joins again first in the
  next pairing window on its network, or with "Bring a device back
  online", and its leaving is forgotten when the module restarts.
- **Bluetooth** is reported as `bluetooth` once something listens, with
  each listener as a radio. Its devices have `network` `bluetooth`.
- **The map.** Every Zigbee network has `map`
  ([module protocol](../contracts/module-protocol.md#a-networks-map)):
  `network_map` is done at once with a map made up from the network's
  devices that answer, the same at every read. Those that switch and run on
  no battery route: about half of them speak with the radio, the others
  through one of those, in their own room where there is one, and each hears
  up to three more routers beside it. Every other device is the child of a
  router, of its room first, or now and then of the
  radio. A stopped network's map is 1006, a network it does not have 1001.
- **Stopping and starting.** Every network has `control`
  ([module protocol](../contracts/module-protocol.md#stopping-and-starting-a-network)).
  `network_stop` is done after 1 s: the network and its radios are
  `stopped`, its devices `offline` with their values `unavailable`, its
  pairing window closed (`cancelled`). `network_start` and
  `network_restart` show the network `starting` for 2 s, its devices
  offline, then `running` with every device that was there back and
  reporting its values; a device that left its network or is out of reach
  stays away. A network already as asked is done at once, another request
  while one is under way is 1004, a network the module does not have 1001.
  While a network is stopped, commands to its devices are 1006, a pairing
  window on it 1006, adding a Bluetooth device and reconnecting one of its
  devices end with an error step, and bringing a device back online by a
  fault does nothing. What was asked is written to the home file at once
  (`stopped`), so the network is still stopped when the module starts
  again; removing a network, or the last Bluetooth listener, forgets it
  and ends a stop or start under way (`cancelled`).
- **The home file** keeps the networks as `zigbee: {radio: smhub, channel:
  20}` and `zigbee2: {radio: ultima, channel: 25}`, the listeners as
  `bluetooth: [hub_proxy]` and the stopped networks as `stopped: [zigbee2]`;
  a device on a network names it (`network: zigbee`).

**Reconnecting a device.** The conversation `reconnect` ("Reconnect a
device", purpose `reconnect`, for every device) is started by the core for
one device ([module protocol](../contracts/module-protocol.md#reconnecting-a-device)).
A simulated person does what its steps say:

- a device that answers already ends it at once (`done`, naming it);
- otherwise it waits up to 4 minutes, saying what to do for the way the
  device connects: a device on a simulated Zigbee network "The Zigbee
  network is open for it", with how its type is reset (a lamp is switched
  off and on 5 times, a battery device's button held for 5 seconds); a
  Bluetooth device "Listening for it"; one on the home network
  (`network: lan`, or an id that starts with `wifi_`)
  "Searching the home network for it by its hardware address"; any other
  "Waiting for it to answer". The time left is told every minute;
- 6 s into the wait the device comes back, as when the person switched it
  off and on: it reports every value, and the conversation ends with `done`
  naming it, "“Kettle” is back";
- a device out of reach (the faults flow, or `offline` with `stay`) never
  comes back: the wait ends with a choice, "Open again" ("Listen again",
  "Search again", "Try again") for another 4 minutes or "Stop";
- for a device that broke ("Break a device and bring a new one", or
  `replacement`) a different device answers: the one the fault brought
  for it, or else a new one of its type that joins now, without a name or a
  room; the conversation ends with `done` naming it, "A different device
  answered", and the core offers to put it in the broken one's place;
- a generated sensor is not reconnected (1002), an unknown device is 1001,
  and started without a device the conversation is an error step.

**Reading a device again.** The module offers `refresh`: asked
`device.refresh` for a device that is back, it reports every value again.
A device with a battery sleeps and is not read on request (1002); one
that is offline, or back without a report and still silent, does not
answer the read, and nothing is reported.

**Replacing a device.** The module offers `replace`: told that one of its
devices took another's place (`device.replaced`), it gives the new one the
old one's own name and room in its file when the new one has none, as a
Zigbee module carries over groups and bindings; `device.remove` for the
old one follows. So a replacement can be tried with no radio: "Break a
device and bring a new one", then "Replace this device…" on the broken one
([API](../contracts/api.md#replacing-a-device)).

**The weather at a place.** The module offers `forecast`, so that the
weather at an event's place
([API](../contracts/api.md#the-weather-at-an-event)) can be tried, and its
answer checked against the contract, without the internet. In a home file
with households, `weather.forecast` answers with the weather of the
household nearest to the point, hourly for the whole span asked for: the
same condition, temperature, rain and wind as that household's `weather`
device tells for the hours and days both have. Without households it makes
up a forecast at the point, from the current hour hourly for 60 hours and
then every six hours, nine days in all (warmer towards the equator, warmest
at 14:00 UTC, light rain one hour in seven). It keeps nothing.

## Firmware updates

The module offers `firmware`, so the firmware updates of the core and the
UI can be tried without a device
([module protocol](../contracts/module-protocol.md#firmware-updates)). A
device whose entry in the home file has `firmware` reports `firmware`
and runs `firmware.version` (its `versions.software`); the others report
neither and cannot be updated.

- **A check** (`firmware.check`, for one device or all) takes 1.5 s. Each
  device looked up then reports `checked_at` and, when its entry has an
  `update` other than its version, that update: 184,320 bytes and about
  25 s for a device on mains power, which must stay powered; 157,312 bytes
  and about 35 s for one that sleeps (the battery sensors, remotes,
  radiator valves, locks, smoke alarms and tags), which fetches it when it
  wakes up; a plug's may make it leave its network. The check ends `done`
  with how many devices were looked up and how many updates were found.
  What a check found is forgotten when the module restarts, until the next
  check.
- **Installing** (`operation.start`, kind `firmware_update`, with
  `options.version`): refused with 1002 for a device without firmware,
  1003 for a version that is not offered, 1004 while it updates, 1006 when
  it is offline and does not sleep. A device that sleeps is `queued` for
  8 s ("Waiting for the device to wake up"); then the image is sent, 5 %
  a second (4 % for one that sleeps), each step reported as `running` with
  its progress. At 100 % the device restarts: it is offline for 3 s, then
  back with the new version in `versions.software` and without the
  update, and the update ends `done`. The file keeps the new version.
- **A failure:** an entry with `outcome: fails` stops at 40 %: `failed`,
  "The device refused the new firmware: its check of the image failed.";
  the device keeps its version and the update stays offered.
- **Stopping** (`operation.cancel`): an update that waits or is being
  sent ends `cancelled`; one that is being installed (the restart) is not
  stopped, and the answer is 1004.

## Firmware too old

So that the core's and the UI's handling of a device too old for its
module can be tried ([module protocol](../contracts/module-protocol.md#firmware-too-old)),
the simulation needs firmware v2.0.0 of what it marks too old, which runs
v1.4.2; its instructions for updating are this section.

- **Found and refused:** the `lan` search lists "Old Wi-Fi bulb"
  (`wifi_old_bulb`, "Simulated bulb B1, 192.0.2.34") with
  `firmware_required`. Choosing it all the same answers an `error` step
  ("This device's firmware is too old") whose `firmware_required` names
  it and its model; it is never added.
- **A device made too old** (the `faults` flow, or the action
  `too_old`) is reported with `firmware_required` and its readings as
  unavailable; it is not read, and its commands are refused with 1006.
  Made new enough again (`new_enough`), or updated through HomeSM
  ([Firmware updates](#firmware-updates)), it is reported without it and
  reports its values again. Neither is kept when the module restarts.

## Diagnostics: events and faults by request

`operation.start` with the kind `diagnostics` does the same as the `event`
and `faults` flows, for tests and scripts. `options` holds `action` and
its fields; `device` may be given in the request or in `options`. The
answer is `accepted`, and `operation.updated` follows with `done` and what
happened, or the request is refused with 1003 when the action does not
fit (1001 for an unknown device).

| `action` | Fields | What happens |
|---|---|---|
| `offline` | `device` (all when left out), `seconds`, `stay` | the device goes offline: its values become `unavailable`, commands fail; back after `seconds` when given; with `stay` true it is out of reach, and reconnecting it does not bring it back |
| `online` | `device` (all when left out), `report` (`all` unless given) | back online; with `all` every value is reported again, with `read` nothing is reported but the device answers a read (`device.refresh`), with `none` it answers no read either until it reports by itself |
| `burst` | `count` (default 10,000, at most 100,000), `device` | sensor values change by their smallest step as fast as the module sends: 500 every 10 ms. The operation is done when the last is sent; `operation.cancel` stops it |
| `gap` | | the module fills the kit's queue faster than it drains, so changes are lost and the kit sends `gap` (`overflow`); the core takes new snapshots |
| `slow` | `ms` (default 3,000, at most 60,000), `count` (default 5) | the next `count` answers to requests come `ms` late; past 5 s the kit answers 1004 for the module, as for a module that hangs. Commands' outcomes are later by the same time |
| `crash` | `code` (default 1) | the module saves its state and exits with `code` after 200 ms, for the module host to restart it |
| `press` | `device`, `part` (default the first button), `event` (`pressed`, `multi_pressed`, `long_pressed`), `count` (2–10, for `multi_pressed`) | a button event; `long_pressed` is followed by `released` 1.5 s later |
| `motion` | `device` | motion now (a motion sensor's presence, a camera's motion), cleared as the device's behaviour says; always a new detection: a device that still sees motion reports clear and then motion, so what waits for motion to start sees it |
| `trigger` | `device` | an alarm panel goes off: `state` is `triggered`, and the event `triggered` is sent |
| `set` | `device`, `capability`, `value`, `data`, `hold_s` (default 600) | the value is set as if the device reported it, without a command and without a cause, and held for `hold_s` against its behaviour |
| `too_old`, `new_enough` | `device` | its firmware becomes too old for the simulation, or new enough again ([Firmware too old](#firmware-too-old)) |
| `replacement` | `device`, `type` (its own when left out) | the device breaks: it goes offline for good; a new one of its type, or of `type`, joins at once on its network, with the id `<device>_new` (numbered when taken), no name and no room, to replace it with. A generated sensor is not replaced |

```json
{"op": "op_1", "kind": "diagnostics", "device": "bedside_remote",
 "options": {"action": "press", "part": "button_2", "event": "multi_pressed", "count": 2}}
```

## The clock

Everything that follows the time of day, the households, the plans, the
people, the weather and the pictures, asks one clock. It is the machine's,
until the set-up conversation `clock` sets it: for a program that makes a
home's past, an hour or a day at a time, and wants each moment to look as
it was. The conversation is not in the module's list of flows, and like
every set-up conversation it is refused to the visitors of a public demo.

- `setup.start` with the flow `clock` gives a form, answered with
  `{"at": <ms>}`: the clock stands at that time and runs on from it. The
  module reports every value that differs, stamped with that time, and then
  answers `done` with how many it were. `{"at": null}` returns to the real
  time in the same way. Each setting is a conversation of its own.
- **What was made a while before may stay:** with `"keep": [{"device":
  "reading_lamp", "capability": "onoff", "value": "on", "to": true,
  "for_ms": 5400000}]` beside `at`, a value stands as the home made it in
  place of what its plan says, for the time given, but not past the plan's
  next time for it. 200 values at most; one the device does not have is
  left out, with a line in the log.
- **Forward only:** a time before the last one set ends in an error step.
  After the return to the real time any time may be set again.
- **Nothing stays on its way.** Commands under way are done, coverings
  have arrived, machines and players are where the plan has them. What a
  person, a scene, a rule or an event changed on a value goes back to what
  it was before the first change; energy totals never go back.
- **What stays on the real clock:** the time a covering travels, a song
  lasts, a command takes and a change holds.
- The kit holds a radar's, a tracker's and a car's places back for up to
  200 ms, so those can arrive after the answer.

## Measurements

Generated sensors are temperature and humidity sensors with a battery:
four values each, so 100 sensors give 400 values and 500 give 2,000. Their
ids are `gen_0001` onwards, by number, so they keep their ids across
restarts; each has its own daily range between 18 and 23.5 °C. They are
set with the `scale` flow or in the file (`generate`). A removed generated
sensor is listed under `generate.removed` and not made again.

## Limits

| Limit | Value |
|---|---|
| Devices listed in the file | 1,000 |
| Generated sensors | 1,000 |
| Commands and diagnostics in progress | 128 (the kit lets 64 commands through at a time) |
| Firmware checks and updates in progress | 128 together; one update per device |
| Networks being stopped or started | one change per network, three at most |
| Open set-up conversations | 16; one left alone for 30 minutes ends |
| Notes waiting in the kit's queue | 8,192: when many devices are added at once, the module waits for room instead of losing notes |
| Timers handled before requests get a turn | 1,000 |
| A burst | 100,000 changes, 500 every 10 ms |
| The longest timer, answer delay and command deadline | 30 days, 60 s, 1 hour |
| A label, a room | 60, 100 characters |
| `times` of one value; its jitter; its `for_s` | 24; 240 minutes; one day |
| Songs, rooms of a vacuum, occasions of a camera | 100, 40, 20 |
| A camera's picture file | 2 MiB |
| Still pictures and speech clips | 4 of each held, each for 10 minutes; 4 connections at once for each, one request each, a request head of 8 KiB within 5 s, the answer within 30 s |
