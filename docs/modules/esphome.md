# The ESPHome module

The module `esphome` connects devices that run ESPHome firmware, over
ESPHome's native API on TCP port 6053: plain, or encrypted with the device's
key (`api: encryption: key` in its YAML file), which most current devices
use. It is a role of the HomeSM executable (`homesm module esphome`) and
speaks the [module protocol](../contracts/module-protocol.md). It offers
`setup` and `remove`, and one set-up flow, `add` ("Add an ESPHome device").

## How it talks to a device

- **One session per device, for everything live.** The module connects,
  says `Hello` (client info "homesm", API 1.10; a device with a higher
  version is not refused), then asks `DeviceInfo` and `ListEntities`, and
  subscribes to states. From then on the device pushes every state change
  on that connection, from any source: its own automations, a button on
  it, another client. Nothing is polled.
- **API passwords** are gone from current ESPHome, which authenticates at
  `Hello`. Only for a device added with an API password does `Connect` go
  first, with the password; when no answer comes within 1 s the device has
  no passwords any more ("this device no longer uses API passwords; use its
  encryption key"). An older device without a password, which closes the
  connection when it is asked for its entities without `Connect`, gets a
  second session that sends `Connect` with no password.
- **Commands on the same connection.** A command goes out as the device's
  own request (`SwitchCommandRequest`, `LightCommandRequest`,
  `CoverCommandRequest`, `ClimateCommandRequest` and so on). The state the
  device sends back is reported first, with the command's cause, then the
  outcome `confirmed` with what the device reported ("The device reported
  on, level 25 %."). Something that takes time to get there confirms when it
  reports that it is on its way: a cover or a valve opening or closing, an
  alarm panel arming. ESPHome sends no state when nothing changed: a command
  whose result the device already showed is `confirmed` at once ("The device
  already reported on."). A button press is `sent`, since ESPHome does not
  confirm one. No state that shows the command before the deadline gives
  `unknown`; a device that cannot be reached gives `failed`.
- **The device's own requests are answered:** pings, a request for the
  time (devices that take their clock from the client), and a device that
  says goodbye (it restarts or updates) is connected again.
- **A device that goes away** is seen when its connection closes, or when a
  ping sent after 60 s of silence gets no answer within 15 s (a device that
  loses power closes nothing). It is reported `offline` and its values
  `unavailable`; the module connects again after 1, 2, 5, 10, 30 and then
  every 60 seconds. After three failures in a row, and after every 20 more
  while it stays away, it also asks the network for ESPHome devices (at most
  every 5 minutes) and follows a device that answers with the same MAC
  address at a new address.

## The encrypted connection

`Noise_NNpsk0_25519_ChaChaPoly_SHA256`, as ESPHome uses it, from the crate
`homesm-noise`, which builds the pattern NNpsk0 from its primitives
(X25519, ChaCha20-Poly1305, SHA-256 or SHA-512 and HKDF from its HMAC; the
app's link uses it with SHA-512); the ephemeral key comes from the
operating system's random source for each connection.

- **Frames:** the byte 1, a two-byte length, the frame. The module sends an
  empty hello frame and the first handshake message (`psk, e`, after a zero
  byte) together; the prologue is `NoiseAPIInit` followed by the hello
  frame's length and contents (two zero bytes). The device answers with its
  own hello (the byte 1, its name and its MAC address) and the second
  handshake message (`e, ee`, after a zero byte), or a refusal (the byte 1
  and a reason). Afterwards each frame holds one encrypted message: its type
  and its length, two bytes each, then the message.
- **Plain frames:** a zero byte, the message's length and type as varints,
  the message.
- **Telling the cases apart:** a device that speaks the other kind answers
  with a frame of its own kind and closes. A plain answer to an encrypted
  start means the device has no encryption; an encrypted answer to a plain
  start means it needs its key; the refusal "Handshake MAC failure", or a
  second message that fails its authentication, means a wrong key.
- **The protobuf messages** are encoded and decoded by hand (varints,
  length-delimited fields, 32-bit floats; unknown fields skipped; repeated
  numbers packed or not), with the message and field numbers of ESPHome's
  `api.proto`.

## Adding a device

The `add` flow starts with a progress step while the module asks the
network: one mDNS question for `_esphomelib._tcp.local` sent to
224.0.0.251:5353 from an ordinary port, so that devices answer this module
directly, and 3 seconds of listening. The answers' TXT records give each
device's friendly name, MAC address and whether it uses encryption. The next
step arrives as `setup.updated`: a choice of the devices found (name,
address, "encrypted", "already added") and "Enter an address".

The form that follows asks for the address (an IP address or a host name,
with `:port` when it is not 6053; filled in for a device that was found), the
encryption key (`format: password`; empty for a device without encryption)
and the API password (`format: password`; only for older devices). An
address or a key that cannot be right (a key must be 32 bytes in base64, 44
characters) shows the form again with the reason. Otherwise the module
connects, reads what the device is, and answers `done` ("Added Kitchen
plug") or `error` with what went wrong in plain words:

| Error | When |
|---|---|
| The device cannot be reached | nothing answered at the address |
| An encryption key is needed | the device uses encryption and the key is empty |
| This device has no encryption | a key was given to a device without encryption |
| Wrong encryption key | the device refused the key |
| Wrong API password | the device refused the password, or needs one |
| API passwords are gone | a password was given and the device did not answer `Connect` within 1 s: it no longer uses API passwords; use its encryption key |
| The device did not answer | no answer within 4.5 s, so that the step is answered within the protocol's 5 s |
| Not an ESPHome device | something else answered |
| Nothing to show | the device has no entity this module maps |

A device with an alarm panel that asks for a code (to disarm, or also to
arm) gets one more form before `done`: "The alarm's code" (`format:
password`). The code is kept with the device and sent with each arm and
disarm that needs it; left empty, HomeSM cannot arm or disarm the panel
(1002), and it is armed and disarmed at the panel only.

From an error step, any answer goes back to the form. A device that is
already added gets its new address, key, password and alarm code.

A choice is answered with `{"choice": "<id>"}`, the form with
`{"address": "192.168.1.50", "key": "…", "password": ""}`, the code's form
with `{"code": "…"}`.

## The device

| Field | From ESPHome |
|---|---|
| id | `esphome_` and the MAC address: `esphome_a842e3c3a1b2`, the same across restarts and new addresses |
| identifier | `mac`, `a8:42:e3:c3:a1:b2` |
| maker, model | from the project name `vendor.product` when the firmware is built as a project (`athom`, `smart-plug-v2`); otherwise the chip's maker and the board (`Espressif`, `esp32dev`) |
| versions | software: the project's version and the ESPHome version ("1.2 (ESPHome 2025.10.3)"); hardware: the board |
| suggested room | the device's `suggested_area` |
| kind | `grid_meter` for a P1 reader (below); `gas_meter`, `water_meter` or `heat_meter` for a device whose totals are all of that one meter and that has no part of a thing a person controls (below); otherwise the kind of the parts other than gas, water and heat meters, when all of them that have one agree |
| labels of the parts | the entities' names; an entity without a name of its own takes the device's friendly name |

## Mapping

Each entity a person uses becomes a part, its id the entity's object id
(lower case letters, digits and `_`, at most 32 characters, `_2` and on for
a repeat), the same as long as the device's configuration names its
entities the same. Entities disabled by default are left out, and so are
switches and lights that are settings of the device itself (entity category
`config` or `diagnostic`).

| Entity | Part | Capabilities | Kind |
|---|---|---|---|
| `light` | one per light | `onoff`; `level` (transition) with brightness; `color` with RGB; `color_temperature` with colour temperature or cold and warm white, limited to the light's mireds as kelvin; `light_effect` with the light's effects (without "None") | `light` |
| `switch` | one per switch | `onoff` | `plug` for device class `outlet`, or when the device's name, friendly name, board or project says "plug"; `switch` for device class `switch`; otherwise none |
| `binary_sensor` motion, occupancy, presence | one each | `occupancy` (occupied) | `motion_sensor` |
| `binary_sensor` door, window, opening, garage door | one each | `contact` (open is true) | `contact_sensor` |
| `binary_sensor` moisture | one each | `water_leak` (leak) | `leak_sensor` |
| `binary_sensor` smoke, carbon monoxide | one each | `smoke` (detected), `carbon_monoxide` (detected) | `smoke_sensor` |
| `cover` | one each | `window_covering`: position (0 % closed, 100 % open; a cover without positions reports 0 or 100), moving (opening, closing, stopped), tilt when it has one; features position and tilt as it has them | `blind`, `curtain`, `shutter`, `garage_door`, `gate` from its device class; others none |
| `climate` | one each | `thermostat`: setpoint (°C, limited to what the device shows), mode (off, heat, cool, auto, fan_only, dry, as it has them), action when it reports one; `temperature_measurement` and `humidity_measurement` when it measures them; `fan` when its fan modes include two or more of low, medium (or middle) and high: speed from those steps, mode from all its fan modes and its own | `air_conditioner` when it has a dry or fan-only mode; otherwise `thermostat` when it heats or cools |
| `lock` | one each | `lock`: state (locked, unlocked, jammed) | `lock` |
| `fan` | one each | `onoff`; `fan` with speed (its speed steps as %) and mode (its preset modes) as it has them | `fan` |
| `valve` | one each | `valve`: state (open, closed, opening, closing), level when it has positions | `valve` |
| `siren` | one each | `siren`: active | `siren` |
| `alarm_control_panel` | one each | `alarm_panel`: state; the event `triggered` when it goes off | `alarm` |
| `media_player` | one each | `media_playback`: state; `volume`: volume, muted | `media_player` |
| `sensor` temperature, humidity, carbon dioxide, PM2.5, PM10, volatile organic compounds (parts), pressure | the first of each in one part, the second of each in another, in the order the device lists them | `temperature_measurement` (°C; °F and K converted), `humidity_measurement` (%), `co2_measurement` (ppm), `pm25_measurement`, `pm10_measurement` (µg/m³), `tvoc_measurement` (ppm; ppb converted), `pressure_measurement` (hPa; mbar, kPa, Pa and inHg converted) | `air_quality_sensor` with CO₂, particles or VOCs; otherwise `climate_sensor` when both temperature and humidity are there |
| `sensor` power, voltage, current, energy | grouped the same way, those named as a phase with their phase | `power_measurement`: power (W; kW converted), voltage (V; mV converted), current (A; mA converted); `energy_meter`: imported for energy drawn, exported for energy out (Wh; kWh and MWh converted; summed as a total); a home battery's `energy_storage` (level, state) beside its `energy_meter` and power; other energy a `reading` (`energy_total`; MJ and GJ converted too) | none |
| `sensor` gas, water (L; m³, ft³, CCF and US gallons converted), energy that is heat or gas (Wh; kWh, MWh, MJ and GJ converted), volume flow rate (L/min; m³/h, L/h, ft³/min and gallons a minute converted), and a heat or water meter's power and temperatures named so (below) | one per meter, `gas`, `water` and `heat` (`gas_2`… for a second meter of one kind) | `gas_meter`: volume, energy, flow; `water_meter`: volume, flow, temperature; `heat_meter`: energy, power, volume, supply_temperature, return_temperature, flow | `gas_meter`, `water_meter`, `heat_meter` |
| `sensor` battery (%), voltage named "batt…" | grouped the same way | `battery`: level, voltage | none |
| `sensor` illuminance (lx) | one each | `illuminance_measurement` | none |
| `sensor` signal strength (dBm, or %) | one each | `signal`: strength (or quality) | none |
| `sensor` of an LD2450 radar (ESPHome's `ld2450`): each person's X and Y (mm, the icons `mdi:alpha-x-box-outline` and `mdi:alpha-y-box-outline`) and speed (mm/s, `mdi:speedometer-slow`), or by their names ("Target-1 X") when the icons were changed | `target_1`, `target_2`, `target_3`: the first X, Y and speed in the device's order, the second, the third | `target_position`: present, x and y (m, to the centimetre), speed (m/s); field 120° and range 6 m, the LD2450's own | none |
| `event` of class button, doorbell or none | one each | `button` events (multi_press and long_press as its event types have them) | none |
| `button` of class identify | one each | `identify` | none |

- **A plug is one part.** A device with one switch, no light and one group
  of power or energy readings has them on the switch's part: on/off, power
  and energy together.
- **Voltage and current** go with a power reading; without one they are left
  out.
- **Energy drawn and energy out.** An energy sensor is its part's
  `energy_meter`: `imported` for energy drawn, which the core counts as the
  home's use, and `exported` for energy that went out, unless something
  below makes it a `reading` total (`energy_total`) on a part of its own,
  labelled with its name. A total of the state class `total`, one that may
  go down, counts both ways in one register: where the words below give
  it as energy drawn or energy out (not a period's count, heat or gas, nor
  a battery's, whatever the device's level: "Battery Energy Out" beside
  "Battery SOC" is a reading), it is its part's `energy_meter` `net`, and the part reports no
  `imported` or `exported` of it (the core splits it, a rise drawn and a
  fall returned), and one the words give as energy out ("Solar yield") is
  sent turned (`net` = −value), as it rises with what went out; it joins a part with no other energy meter, beside its
  power as any meter does, pairs with no total and is summed with none,
  and among the device's `net` totals a share of a whole or a second total
  of the same is a reading as for every way below. Beside a meter of
  energy drawn and one of energy out of its device or sub-device that
  pair, a `net` total of their words ("Net energy" beside "Energy import"
  and "Energy export") is their energy, a reading; on a P1 reader every
  `net` total is a reading. Otherwise it is a
  reading:
  - it has the last reset type `auto` of ESPHome before 2021.9, or its
    state class is `total` and it is no `net` register as above;
  - its id or name says a battery's charge or discharge and its device
    gives no battery percentage (see "A home battery" below), since a
    battery's charge on a part without `energy_storage` would be counted
    as the home's use;
  - it is heat or gas, energy that is no electricity, and starts again or
    may go down as here (heat or gas that is a meter's total is its
    meter's: see "Gas, water and heat" below);
  - its id or name names a time it starts again after, whatever else it
    says: today, yesterday, an hour, a week, a month or a year ("today",
    "daily", "this hour", "per day", "Energie heute", "Tagesverbrauch",
    "Consumo diário", "Energy produced today"…). A day alone ("Day
    energy", "Afname dag", "Strom Tag") is as often a tariff, and a word of
    a period inside a room's name ("soggiorno", "dagligstue") or a unit
    ("Watt hour") names none.

  Energy went out when its id or name says so: returned, produced,
  generated, exported, fed in, injected, sold, received (a meter's word for
  what the grid took, "Summation received", unless the grid or "from"
  follows it: "Energy received from the grid" is drawn), out (as a word of
  its own that no number follows and no outlet comes before, its number
  between them or not: "Energy out" and "Grid out" are out, "Out 1
  energy", "Energy Out1", "Socket out energy" and "Relay 1 out energy", a
  relay's and a strip's outputs, are drawn), minus, `A-`, reverse, a yield,
  solar or PV, in the languages ESPHome users write ("Einspeisung",
  "Lieferung", "Überschuss", "Teruglevering", "Énergie générée", "Energía
  devuelta", "Energia esportata", "Energia sprzedana", "Dodávka do sítě",
  "Energi till nätet"…), not inside the name of something that draws
  energy (a fridge's "Refrigerador" and "Refrigeração", an awning's
  "Zonnescherm", a converter's "Convertidor", "Wärmeerzeuger"), and not
  beside a pump, a heater, a fan or steam for the sun, a generator, a
  return or reverse ("Solarpumpe", "Solar water heater", "Steam
  generator", "Return fan", "Reverse osmosis"). A vehicle's discharge or
  output is energy it gives the home, so energy out ("EV battery discharge
  energy", "Autobatterie Entladung"), and so are a vehicle's, a wallbox's
  or a charger's discharge with no battery named ("Wallbox discharged
  energy") and energy from a vehicle to the home, the grid or a load (V2H,
  V2G, V2L or V2X written as one word, so a version's "v2" in "Grid Energy
  v2" is none, its id and its name read each alone) with a word of energy
  out beside it (a discharge, out, output, an export, fed in, supplied,
  delivered, to the home, the grid or a load, into the grid in the
  languages read, from the car: "V2H Entladeenergie", "V2H energy to
  home", "V2G Energie ins Netz") or nothing beside it but whole words of
  energy (a compound such as "Energieverbrauch" is judged by its rest), a
  total, a unit ("in" right before it) and numbers ("V2H energy", "V2H
  Energie in kWh"); any other word beside it makes it drawn ("V2H
  Netzbezug", "V2H Ladeenergie", "V2G energy from grid").

  A battery's charge or discharge is what its id or name says ("Total
  Battery Charge", "Batterie Entladung", "Battery energy in", "Grid to
  battery energy", "Hausspeicher Ladung", "Powerwall discharge"): an
  import or an export with the battery's word right before it, or after a
  battery's own word (one that ends as battery, Batterie, Akku…,
  "Thuisbatterij", or a store of electricity, not a brand's) a word of
  energy or "DC" between ("Battery Import", "Battery 1 Lifetime Import",
  "Battery Export", "Battery Energy Import", "Battery DC import";
  "Powerwall Site Import", "Powerwall Energy Import" and "Battery AC
  import" are drawn), or a discharge with no battery named whose word
  stands alone or begins a compound with a word of energy ("Discharged
  energy", "Entladeenergie": a discharge is never a load; "Purkupuhallin",
  an exhaust fan, is none). "Speicher" names a battery only as a store of
  electricity (Batteriespeicher, Stromspeicher, Hausspeicher, Heimspeicher,
  Solarspeicher, PV-Speicher, Akkuspeicher, not in a compound with heat:
  "Nachtstromspeicher"), so "Speicher Ladung", "Pufferspeicher Ladung" and
  "Nachtstromspeicher Aufladung" are drawn; the charge stems lade, laad,
  ladd and lading count at a word's start, right after a prefix of
  charging up (op, opp, up, upp, auf, re: "Batteri opplading") or right
  after a battery's or a store's word ("Akkuladung", not "Battery Blade");
  a thing that draws beside it (a pump, a fan, a lamp, a dehumidifier:
  "Speicherladepumpe") and a loss ("Akku Ladeverlust", "Batteri ladetap")
  make it no battery's. Not a charger's ("Caricabatterie") nor a
  vehicle's, a bike's, a scooter's, a mower's, a robot vacuum's, a power
  tool's, a laptop's or a phone's, which is no home storage ("Car battery
  in energy", "EV battery energy in", "Autobatterie Ladung", "E-bike
  battery charging energy" and "Laptop battery charge" are drawn).

  The words are read without accents and in lower case. A total with the
  state class `total_increasing`, `measurement` or none is a meter when
  nothing else says otherwise.
- **Energy out beside energy drawn.** A meter of energy out is
  `exported` on the part of the meter of energy drawn of its device or
  sub-device whose name differs from its own only by words of direction:
  every word of its own is a word of energy out, and the meter of energy
  drawn has at most one word of its own, one that tells no energy from
  another or a total's (consumed, import, Bezug, from, total). A word of a
  source (the sun, PV, a yield, generation, production) is no word of
  direction: energy out whose own words are only such words pairs only
  with energy drawn whose own word is one of energy used (consumed,
  import, Bezug…). So "Energy Consumed" and "Energy Produced", "Grid
  import" and "Grid export", "Grid Consumption" and "Grid Feed-in",
  "Energie Bezug" and "Energie Einspeisung", "Total energy" and "Total
  energy returned", "Energy Consumed Tariff 1" and "Energy Produced Tariff
  1" are one part's; "Grid import" and "Solar yield", "Grid energy" and
  "Solar energy", "Energy" and "Solar Energy", "Total Power" and "Solar
  Power" (a monitor's two channels) are not. Each meter of energy drawn takes one, the first
  in the device's order that can. A meter of energy out that pairs with
  none is a part of its own, its `energy_meter` with `exported` and no
  `imported` reported; it is grouped with no meter and no power drawn,
  and a power drawn never joins it, whatever order the device lists them
  in. A power out that pairs with none goes, once the others are placed,
  to a part with energy out and no power whose total shares a word of the
  power's, power and energy words and numbers set aside (the first such in
  the device's order: "PV1 Power" to "Total PV Generation", never to
  "Total Grid Sell"), else to one with no energy meter and no power, else
  to a part of its own: never beside a meter of energy drawn, a net
  register or energy out of other words ("PV2 Power" beside them is a part
  of its own).
- **Power.** A power is as the device signs it, unless its id or name
  says energy out (power produced, returned, fed in, solar…): then it is
  its part's power with its sign turned, so a part that gives energy out
  has a power below zero. A power out whose name differs from a power
  drawn's of its device only by words of direction, as the totals above
  ("Power Consumed" and "Power Produced"), is that part's power returned,
  both given as positive numbers: the part's power is drawn less returned,
  sent when either changes, each one's last state held, and nothing until
  both have been heard once.
- **A home battery.** A device or sub-device that gives a battery's
  percentage (device class `battery`, %) and a battery's charge or
  discharge has a part of its own for the battery: `energy_storage`'s
  `level` from that percentage, `energy_meter`'s `imported` from the
  charge and `exported` from the discharge (the first of each), and its
  power from a power whose id or name names the battery (as the device
  signs it, positive while it charges, or from a charge power and a
  discharge power, the charge less the discharge); a battery's energy out
  or power out ("Battery Energy Out", "Battery Power Out") is its
  discharge. `energy_storage`'s `state` comes from that power only where
  the words say its way: with a charge and a discharge power, `charging`
  above zero, `discharging` below, `idle` at zero; with a charge power
  alone `charging` while it is above zero and with a discharge power alone
  `discharging` while it is above zero, no state otherwise; a signed power
  gives no state. A summed power whose sensor has no state yet sends
  nothing. The part has no kind. The core counts no part with
  `energy_storage` as the home's use.
- **Each energy is counted once.** Among a device's totals of each way
  (energy drawn, energy out, a battery's charge, its discharge), read by
  their names, each sub-device's among its own (two circuits on one node
  whose totals are named alike are each counted), and then, for energy
  drawn and energy out, across the device: a total of the whole on the
  main device ("Total Energy") takes the sub-devices' totals of the same
  other words (each "Energy": three phases, or the circuits it sums) as its
  shares, readings, and is the meter; without a whole on the main device
  each sub-device's total is a meter (two circuits are two meters), as it
  is beside a main device's "Energy" with no word of the whole, or beside
  a whole of another energy ("Total solar heater energy"):
  - a phase's total (`L1`, `L2`, `L3`, with a word for a phase before them
    or not: "Faza L1", "Ph L1"; "Phase A", B and C, 1 to 3, or R, S and T,
    as "fase", "fas", "fáze" and "vaihe" name it too) or a
    tariff's (`Tariff 1`, `T2`, `HT`, a day or a night: "Afname dag",
    "Strom Nacht") beside a total of the whole with the same other words
    ("Total energy" beside "Energy L1", "Afname totaal" beside "Afname
    dag", "Total Energy Bought" beside "Day Energy Bought") is a reading,
    and the total of the whole the meter; without such a total, each phase
    and each tariff is a meter. A total that names more than one phase
    ("Energy L1-L3", "Summe L1+L2+L3", `L123`) is a total of the whole, of
    no phase;
  - two totals whose words differ only by words of the whole ("Total",
    "Gesamt", "Gesamtenergie", "Całkowita", "Complessiva", "Kokonais…",
    "i alt", "Summa", "Mains") are one energy ("Energy" and "Total Energy" of a
    plug): the one with a word of the whole is the meter, the other a
    reading;
  - a total with words of its own ("Heat pump energy", "CT2 energy": a
    monitor's clamps on separate circuits) is a meter of its own, beside
    phases or not;
  - a meter stays one: when the device later lists a total beside the
    totals it counted (new firmware with "Total energy" beside the phases
    counted, or "Total Energy" beside "Energy"), its meters go on reading
    the sensors they read, the new total is a reading of its own, and
    phases that come with it are counted with the others; sub-devices
    counted before a whole came on the main device go on, and the whole is
    a reading. The file keeps which sensors the meters read, and a meter
    stays on its sensor while that sensor exists and is still taken as
    energy drawn; a change of these words can move a meter of a device laid
    out before it. A device removed and added again is laid out afresh.

  Words that tell no energy from another (energy, kWh, import, consumed,
  active, meter and the like) are passed over.
- **Gas, water and heat.** Each meter of gas, water or heat on a device or
  sub-device is a part of its own, `gas`, `water` or `heat` (`gas_2`,
  `water_2`… for a second meter of one kind), of that kind, labelled with
  the words its sensors' names start with, else with its first total's
  name; nothing of it is ever an `energy_meter`'s, so none of it is counted
  as the home's electricity. Its totals are those that only rise and never
  start again, as for energy above (not the state class `total`, no old
  last reset, no word of a period; such a total of energy is a `reading`,
  one of gas or water is left out):
  - energy that is heat or gas (in Wh, kWh, MWh, MJ or GJ), no
    electricity: its id or name names the heat or the gas measured ("Heat
    energy", "Heat Meter Energy", "Wärmemenge", "Fernwärme", "Heat pump
    heat energy", "Gas energy", "Gasverbrauch") with no word beside it that
    makes it electricity, or it is in MJ or GJ. Beside heat made, a word of
    electricity used or of an appliance that heats makes it electricity
    ("Baseboard heat energy", "Underfloor heat energy", "Electric heat
    energy", "Heat Energy Consumption" draw); beside a heat meter's heat,
    district heating's or gas, a word of electricity or its power alone
    ("Gas meter consumption", "Gasverbrauch Therme" and "Fernwärme
    Verbrauch" are gas and heat). Electricity is the default: a heat
    pump's energy ("Heat pump energy", "Pompe à chaleur", "Wärmepumpe")
    draws, and so does heat or gas alone ("Garage heat", "Gas boiler", "Gas
    dryer energy", "Värme energi"). It is the gas meter's `energy` when its
    words name the gas as these words do ("Gas consumption", "Gas
    Consumed", "Erdgas", "Consommation de gaz"), else the heat meter's
    `energy` (a total in MJ or GJ named "Gas" alone is heat); energy of the
    device class `gas` is the gas meter's;
  - a volume of the device class `gas` is the gas meter's `volume`. On a
    device or sub-device with a heat meter's energy, a volume of the class
    `water` or `volume` is the heat meter's `volume` ("Volume", "Total
    volume", "Heat Volume": the water through the heating circuit, never
    the home's water) unless its words name water and no heat ("Water
    meter", "Cold water"), when one of the class `water` is the water
    meter's; elsewhere a volume of the class `water` is the water meter's.
    A volume of another class is left out.

  The totals of one value of one meter on a device are weighed by their
  names as energy's are ("Each energy is counted once" above): a share of
  a whole, and a second total of the same ("Water" beside "Water total",
  "Heat energy" beside "Heat energy total"), is a `reading` of its own
  (`volume_total` in litres, `energy_total` in Wh), and the meter is the
  whole's; totals named apart ("Cold water" and "Garden water") are each a
  meter. A total joins the first meter of its kind on its device that has
  no such value yet; one its meter cannot be without (a gas meter's volume
  or energy, a water meter's volume, a heat meter's energy) else opens a
  meter of its own, and any other is a `reading` (a second volume beside a
  heat meter that has one opens no heat meter without heat). A gas meter
  that counts only energy has `volume` listed and never reported, as an
  `energy_meter` with only energy out has `imported`. Each meter keeps its
  part while the sensor it was made from is there and still that meter's,
  and each total that is a reading keeps its own: the file keeps what each
  total was (its meter, or a reading) and its part, so a meter the device
  lists later, before it or after, gets the next free part, and a total
  that becomes another meter's ("Volume" once a heat total comes) is on
  that meter's part.

  Then, on a device or sub-device with that meter's total:
  - a volume flow rate is a meter's `flow` by its words first: when they
    name gas, water or heat (in the languages read: "Gas flow",
    "Wasserdurchfluss", "Débit gaz", "Heizkreis Durchfluss"), the one of
    those the device has, if it has exactly one, and otherwise none ("Water
    flow" on a gas meter is left out); when they name none, the device's
    one meter of gas, water or heat; otherwise it is left out;
  - a power whose words say heat power ("Heat Power", "Wärmeleistung",
    "Heizleistung", "Puissance thermique", "Potenza termica", "Moc
    cieplna", "Lämpöteho", "Heat meter power", "Heat_Power_Production") with
    no word beside it of electricity or of its use ("Heat Power
    Consumption", "Heating power input", "Electric heating power",
    "Leistungsaufnahme": the electricity drawn for the heat; "Heat pump
    power" is the pump's electricity too), or whose words name a heat
    meter's or district heating's heat with no word of electricity beside
    them ("District heating power consumption" and "Fernwärme Leistung
    Verbrauch" are heat, "Fernwärme Strom Leistung" electricity), is the
    heat meter's `power`;
  - a temperature whose words name the supply ("Supply temperature", "Flow
    Temperature", "Vorlauf", "Aanvoer", "Départ", "Mandata", "Zasilanie",
    "Framledning") or the return ("Return Temperature", "Rücklauf",
    "Retour", "Ritorno", "Powrót", "Paluu") is the heat meter's
    `supply_temperature` or `return_temperature`; one whose words name
    water and no heat ("Water temperature", "Wassertemperatur",
    "Température de l'eau") is the water meter's `temperature`.

  A measurement joins the first meter of its kind that has no such value
  yet, and stays what it is otherwise (a temperature a temperature). A
  device whose totals are all of one such meter, with no energy drawn or
  out and no part of a thing a person controls (a light, a switch, a
  plug, a valve, a thermostat, a lock, a cover, a fan…), has that meter's
  kind; with one it is that thing.
- **A P1 reader.** A device built with ESPHome's `dsmr` component reads a
  smart meter's P1 port, and is read as the [P1 module](p1.md) reads a
  meter. It is known by its shape: a device or sub-device that has, each
  way, two meters of energy (no total of the whole of their words beside
  them) that are tariffs' shares whose tariffs differ, as their names tell
  by a tariff's word: "Tariff 1" and "Tariff 2" (the component's names in
  its example, "Energy Consumed Tariff 1" and "Energy Produced Tariff 1",
  with their OBIS codes after them or not), `T1` and `T2`, "laag tarief"
  and "hoog tarief", a day and a night ("Afname dag", "Afname nacht",
  "Injectie dag", "Injectie nacht"). A hybrid inverter's counts of a day
  beside their totals ("Day Energy Bought", "Day Energy Sold") are
  readings, so it is no P1 reader; two circuits' counts of a day ("CT1
  Import Day", "CT2 Import Day") differ by a number that marks no tariff,
  so neither are they. Names that hold no tariff's word by
  the lists ("Verbruik dal", "Verbruik piek", "Teruglevering dal",
  "Teruglevering piek") are four meters of their own, each given the grid
  role by the person. A P1 reader sits at the home's connection to the
  grid: its device's kind is `grid_meter`, and:
  - each way's tariff shares are summed on one part, the part of the first
    share drawn, of the kind `grid_meter`: `imported` the tariffs drawn, `exported` the tariffs
    returned, whatever their names pair by. A sum goes out once each of
    its shares has been heard, and then whenever one of them moves; until
    then nothing. A total of the tariffs' own energy is the sum's whole,
    on the same part: one named by the register of all tariffs (`1.8.0`,
    `2.8.0`), or whose words, numbers and a country's name aside, are the
    tariffs' without their tariff's words (the register of a meter of
    Luxembourg, "Energy Consumed Luxembourg" beside "Energy Consumed
    Tariff 1"). It is sent in the sum's place while not every tariff has
    been heard, so the meter's energy counts once, whether it states its
    tariffs, its whole, or both. Any other meter of the device (an S0
    meter's "Solar Energy", "Heat Pump Energy") is a meter of its own;
  - its power drawn and its power returned are that part's power, drawn
    less returned (as under "Power" above), and each phase's on that
    phase's part with its voltage and current, a part with no kind of its
    own and power alone, the grid part's phase. Beside another part of the
    device that counts electricity (an S0 meter's "Solar Energy") the
    phases can be no phases of the grid part: each phase's power, voltage
    and current are then a `reading` (`power`, `voltage`, `current`),
    never a consumer's power. A power returned that its
    words pair with none pairs with the first power drawn of its phase,
    the whole's with the whole's, when their names pair as the totals' do
    once the numbers in them are set aside ("Power Consumed. OBIS:
    1-0:1.7.0" and "Power Produced. OBIS: 1-0:2.7.0"); a power of a source
    alone ("PV Power") beside a power drawn named by no word of use ("Grid
    power") is a power of its own. Powers named as a power drawn is, a
    word of use put in the place of the word out ("Power Produced" beside
    "Power Consumed"), pair first, whatever order the device lists them
    in, and the others ("PV Power") after;
  - its gas and water meters (`gas_delivered`, `gas_delivered_be`,
    `water_delivered`: device class `gas` or `water`, m³ or litres, a
    total that only rises) are parts `gas` and `water`, kinds `gas_meter`
    and `water_meter`, their `volume` in litres, as the P1 module's. They
    are stamped when the device sends them, not at the time the M-Bus
    meter read them, which is in a text sensor. Its heat meter
    (`thermal_delivered`, in GJ) and its gas in another unit are meters as
    on any device ("Gas, water and heat").

  A device with fewer tariffs (tariffs drawn alone, or one tariff
  returned) is no P1 reader by its shape: each tariff is a meter. A P1 reader's stream server, which passes
  its raw telegrams on over TCP (`stream_server`), is read by the P1
  module as a network bridge instead, with its own checks; a reader added
  both ways is one meter counted twice, so it is added one way.
- **Phases.** Power, voltage, current and energy named as one phase are
  grouped by phase: a part per phase, labelled with the words their names
  start with, or `L1`, `L2`, `L3`. A phase's energy drawn that is a
  reading stays on the phase's part; its energy out that is a reading is a
  part of its own.
- **Sub-devices.** Each sub-device's sensors are grouped among themselves,
  and the main device's among its own: a sub-device's energy stands beside
  its own power, never beside another device's, in whatever order the node
  lists them.
- **Part labels of a group:** the words its members' names start with
  ("BME280" for "BME280 Temperature" and "BME280 Humidity"), or the device's
  friendly name.
- **Event types** become button events: `single`, `press`, `click`, `tap`,
  `ring` and the like give `pressed`; `double` gives `multi_pressed` with
  count 2, `triple` count 3; `long`, `long_press`, `hold` give
  `long_pressed`; `release` gives `released`. Others are left out.
- **Values:** a light's brightness 0–1 as 0–100 %, its RGB at full
  brightness (the largest channel at 255), mireds as kelvin; no effect
  ("None") is reported as no value. A sensor without a state yet sends no
  reading.
- **Climates:** ESPHome's two automatic modes (keeping between two
  temperatures, and the device's own) are both `auto`; `set_mode auto` asks
  for the first when the device has it. A climate with two set temperatures
  reports as its setpoint the lower one while heating, the upper one while
  cooling, and their middle otherwise. Its actions are reported as they are,
  drying and defrosting included; a climate without a state yet sends no
  reading.
- **Locks** that are locking, unlocking or opening report no new state until
  they are there; an opened lock (its latch drawn back) is `unlocked`.
- **Alarm panels:** armed for a holiday is reported as `armed_away`, armed
  with some zones left out as `armed_home`; disarming on the way is not
  reported.
- **Media players:** idle and on are `stopped`, announcing is `playing`.
- **People a radar follows.** A person an LD2450 no longer follows is
  unknown in ESPHome: `present` false and no `x`, `y` or `speed`. Its
  angle, distance and resolution sensors are left out (they come from X
  and Y), and so are its counts of people; whether anyone is there is its
  binary sensor `has_target` (`occupancy`). Its field of view and range
  are sent each time the device connects. ESPHome sends a sensor's value
  at most once a second unless the device's YAML file says otherwise: for
  dots that move smoothly on the plan, X, Y and speed get `filters:
  [throttle_with_priority: 200ms]`. However often the radar reports, the
  module sends each person's position at most every 200 ms, the latest
  ([module protocol](../contracts/module-protocol.md#values-and-quality)),
  and the core keeps none of it
  ([capabilities](../contracts/capabilities.md#peoples-positions)).

## Commands

| Command | Sent to ESPHome |
|---|---|
| `turn_on`, `turn_off`, `toggle` | a switch's or a light's state; `toggle` from the state the device last reported |
| `set_level` | the light on, brightness = level / 100; 0 % is sent as 1 %, since ESPHome turns a light off at brightness 0 |
| `set_color` | the light on, RGB with the largest channel at 1, colour brightness 1; black is refused (1003) |
| `set_color_temperature` | the light on, colour temperature in mireds (1,000,000 / kelvin) |
| `set_effect`, `stop_effect` | the light on with the effect by name; the effect "None" |
| `identify` | a press of the identify button |
| `window_covering`: `open`, `close`, `stop`, `set_position`, `set_tilt` | position 1 or 0; stop (only a cover that can stop); the position or the tilt / 100 (only a cover that has them) |
| `thermostat`: `set_setpoint` | the target temperature; with two, the one the mode keeps, or both moved with the band between them kept |
| `thermostat`: `set_mode` | ESPHome's mode; a mode the device does not have is refused (1003) |
| `fan` on a climate: `set_speed`, `set_mode` | the nearest speed step as its fan mode (0 % is off when it has an off fan mode); a fan mode, or one of its own |
| `onoff`, `fan` on a fan: `set_speed`, `set_mode` | its state; the nearest speed step, the fan on (0 % turns it off); a preset mode, the fan on |
| `lock`: `lock`, `unlock` | lock, unlock |
| `valve`: `open`, `close`, `set_level` | position 1 or 0; the level / 100 (only a valve that has positions) |
| `siren`: `start`, `stop` | on, with its duration in whole seconds when the siren takes one; off |
| `alarm_panel`: `arm`, `disarm` | arm home, away or night (a mode the panel lacks is refused, 1003), disarm; with the code from set-up when the panel wants one |
| `media_playback`: `play`, `pause`, `stop` | play, pause (only a player that pauses), stop; `next` and `previous` are refused (1002) |
| `volume`: `set_volume`, `mute` | the volume / 100; mute or unmute |

A `transition` goes out as the transition length in milliseconds. ESPHome
chooses the light's colour mode for what is asked. The effect `speed`
argument and the `identify` duration are accepted and not used: ESPHome has
neither. Every command is checked first against the catalogue and the
device's own lists: an effect the light does not have, a kelvin outside its
range, a level outside 0–100 is refused with 1003 and never sent; a command
of a capability the part does not have, with 1002. A deadline that has
passed is refused with 1005.

Confirmation compares what the device reports with what was asked: a level,
a position, a speed or a volume within 1 %, a colour temperature within
1 %, a set temperature within 0.3 °C, each colour channel within 3 of 255,
everything else exactly.

## Its file

`devices.json` in the module's data folder, format 1: for each device its
id, MAC address and address, its encryption key, API password and alarm code
when it has them, and what it said about itself when last seen (names,
board, versions, suggested area, and its entities), so that it is described
the same while it cannot be reached, with the energy sensors its meters
read (`meters`, by key and sub-device) and its totals of gas, water and
heat with what each was (its meter's capability, or `reading`) and its
part (`media`), so that they read the same on the same parts after a
restart. It holds keys, so on Unix it is
readable by the module's
user only (mode 0600), written whole through a temporary file with that mode
and a rename, when a device is added, removed, moves or changes what it
lists. `backup` copies it and gives the copy the same mode. A file that
cannot be read leaves the module without devices, its health `degraded`
with the reason, and the file untouched.

## Limits

| Limit | Value |
|---|---|
| Devices | 64 |
| Entities read per device | 256 |
| Commands waiting for one device's answer | 16; queued for its task, 16 more |
| A message from a device | 64 KiB (an encrypted frame is at most 64 KiB by its format) |
| Effects per light, event types per event entity | 200, 16 |
| People one device follows (an LD2450 follows 3) | 6 |
| A radar's positions | at most every 200 ms per device |
| Modes or fan modes per entity, presets or tones per entity | 16, 32 |
| Kept names | 120 bytes; labels 60 characters |
| Connecting | 3 s for TCP; 10 s for a whole session start (4.5 s in the set-up flow) |
| Writing to a device | 5 s |
| Devices found in one search | 64 |
| Open set-up conversations | 8; one left alone for 30 minutes ends |

## How it is verified

| What | On what |
|---|---|
| The Noise construction: both handshake messages, the handshake hash and four transport messages | the cacophony test vector for `Noise_NNpsk0_25519_ChaChaPoly_SHA256` (fixed ephemeral keys, prologue and payloads) and the `snow` crate in both roles, in `homesm-noise`; unit tests |
| Every protobuf message used, both ways: exact bytes of `HelloRequest`, `ConnectRequest`, `SwitchCommandRequest`, `ButtonCommandRequest`, `GetTimeResponse`, `CoverCommandRequest`, `ValveCommandRequest`, `LockCommandRequest`, `FanCommandRequest`, `ClimateCommandRequest`, `SirenCommandRequest`, `AlarmControlPanelCommandRequest`, `MediaPlayerCommandRequest`; `LightCommandRequest` field by field; `HelloResponse`, `DeviceInfoResponse`, the list responses of every kind read (colour and climate modes packed and not, the flags of lights from before colour modes), every state message, unknown fields and broken messages | unit tests |
| Entities into parts, kinds, labels, readings and units; the plug and air groupings; climates with one and two set temperatures; commands into requests and their confirmation, also by a state on the way | unit tests, on the fake device's entities and on a smart plug's |
| Energy drawn becomes `imported` and energy out `exported`, each counted once: a monitor with an import total and its export on one part, a daily count, a returned tariff and a German feed-in each a part of its own with `exported` alone, a `total` that may go down a `net` register of its own (and beside a power, energy out pairing with none, a day's count, the old last reset and heat readings), a total with the old last reset and "Energie heute"; an import, an export and a day's export count; the four pairs of names that differ by words of direction, and a grid import beside a solar yield; a grid pair with a solar total and its power beside it, the sun's power below zero; a P1 reader's tariffs summed on one part and its power drawn less its power returned, nothing sent until both were heard, and a power fed in alone with its sign turned; a home battery with its percentage, signed power, charge, discharge and a day's charge, beside a grid import, and with a charge and a discharge power giving its state, and without its percentage its totals readings; a three-phase meter with its totals returned, the whole's on the meter, the phases' readings; a three-phase meter with a total of the whole (named `L1` and "Phase A"), and without, and with a total that names its phases ("Energy L1-L3"); a monitor of separate circuits, and of three phases beside another circuit, with a total of the whole and without; a Belgian meter's day and night tariffs, each counted with one tariff returned and summed with both, and beside their total, and a UK and a German two-tariff meter's, each tariff counted; rooms and units with words of a period inside them; a fridge whose name holds a word of energy made, in Spanish and Portuguese; energy made and counts of a day in Portuguese, Spanish, French and Italian; Athom's plug with its energy since the start and its total; a total listed after the device was laid out beside its phases or its energy, the meters reading what they read, kept in the file; a hybrid inverter's day counts, battery charge and discharge, energy sold and made; heat and gas no use beside a heat pump's draw, and heat or gas beside an appliance, energy received from the grid and a socket's output drawn; two sub-devices whose totals are named alike, each counted; three phases and two circuits as sub-devices beside a total of the whole on the main device, counted once, by the whole, and without one each counted, a whole that came after the sub-devices were counted a reading; the state class and last reset read from the list message and kept in the file | unit tests on their entities, each asserting the parts with an `energy_meter` and the watt-hours they give; the words themselves in `homesm-modkit` (`energy.rs`) |
| Gas, water and heat: an unnamed volume and a total volume beside heat on the heat meter, a "Water meter" beside it on the water meter; HeishaMon's heat power consumption, listed first, the pump's power and its heat power production the heat meter's; "Water" beside "Water total" and "Heat energy" beside "Heat energy total" one meter and a reading each; a flow named for water on a gas meter left out, an unnamed one the gas meter's; a meter listed later before another keeping its part; a valve with a water meter a `valve`; a second volume of a heat meter a reading; a gas meter in m³ with its flow in m³/h, the device a `gas_meter`; two water meters, in litres and in US gallons, on `water` and `water_2`, the water's temperature and the flow on the first; a heat meter in GJ with its heat power in kW, supply and return temperatures, its volume and its flow in L/h on one part `heat`; gas in kWh beside electricity, only the electricity counted and no kind, and alone a `gas_meter`; a day's gas and heat, gas that may go down, a flow beside a gas and a water meter whose words name neither, and a heat pump's power and energy beside its heat, none of them a gas, water or heat meter; a P1 reader's `thermal_delivered` in GJ on `heat`, the device a `grid_meter`; nothing of them on an `energy_meter` | unit tests (`map.rs`), each asserting the part, capability, value and number reached; the words in `homesm-modkit` (`energy.rs`) |
| A P1 reader built with the `dsmr` component, its sensors as the component's page lists them, named as its example names them, with their OBIS codes after them and without, in its order and with the powers and phases first: a `grid_meter`, its grid part one too, its phases kindless parts of power alone and no other part counting energy; two tariffs each way summed on one part, nothing until every share was heard, then each time one moves; the power drawn less returned on that part, each of three phases' on its part with its voltage and current; gas and water in litres on parts `gas` and `water`; a sensor of no class left out. With Luxembourg's registers of all tariffs beside them, one part: the tariffs stated, the wholes, or both, each counted once; an S0 meter of the sun and a heat pump's beside them, meters of their own, the phases then readings. A power of the sun listed before the power returned, which pairs first, by names with their OBIS codes and without. Two circuits' day counts both ways, no P1 reader. A Belgian meter's day and night tariffs both ways summed, and with one tariff returned no P1 reader. Tariffs drawn alone, no P1 reader. A hybrid inverter's day counts both ways beside their totals, no P1 reader, its PV power a power of its own | unit tests (`map.rs`); the sensors' names, units and device classes from the component's page and its `sensor.py`, not from a device |
| Sessions: plain, encrypted with the key, a missing, a wrong and an unneeded key told apart; a current device that gets no `Connect`, and a password given to one (the error within 1 s); an older device's API password refused and accepted; an older device without a password that gets its second session | unit tests against a fake device on a local port that speaks the device's side: the Noise responder with a known key, ESPHome's refusals, a switch that sends no state when nothing changed |
| The Bluetooth proxy's messages, which the Bluetooth module uses with this module's connection code: the subscription to advertisements, raw batches, an advertisement taken apart, the scanner's state and mode, what a proxy can in `DeviceInfoResponse` | unit tests; the numbers from ESPHome's `api.proto`; the fake device made a proxy in the Bluetooth module's tests |
| An LD2450's people: their parts, by icon and by name, the field of view and range, positions in metres, no one when ESPHome says unknown; at most every 200 ms however often the radar reports | unit tests on its entities as `ld2450` lists them; `tests/e2e.rs` against a fake LD2450 that reports every 25 ms |
| The whole module as the core sees it: `hello`, snapshots, `subscribe`; the `add` flow by address with an unreachable address, a short key, an unneeded key, a missing and a wrong key, and the right one, and the alarm's code given and left empty; commands confirmed (also at once when nothing changed) for a switch, a light, a blind, a heat pump and its fan, a lock, a fan, a valve, a siren, an alarm panel (armed, and disarmed with its code) and a speaker; `sent` for a button; refused (1002, 1003, and a disarm without a code); failed while offline; motion, a door, smoke, button events and an alarm going off pushed by the device; air readings converted; a device that loses power and comes back; a restart that connects with the kept key; the file's mode; backup and removal | `tests/e2e.rs`, against a plain and an encrypted fake device |

Nothing is verified on real hardware, with an encrypted device or a plain one.
The framing, the prologue and the refusal texts follow ESPHome's and
aioesphomeapi's published behaviour. The message numbers, and the fields and
enums of the state and command messages of covers, climates, locks, fans,
valves, sirens, alarm panels and media players, were compared with ESPHome's
current `api.proto` (its development branch, November 2026) and match. The
fake device is written from the same reading, so a difference from real
devices in the framing would not show in these tests.

## What it does not cover

- **Entity kinds:** numbers, selects, texts, text sensors, dates and times,
  cameras, updates, water heaters, and everything else not in the mapping
  above.
- **Within the kinds it reads:** binary sensors of other classes
  (connectivity, gas, safety, vibration, power, and none), sensors of other
  classes or units (AQI, VOCs as a mass, frequency, power factor, and sensors
  without a class), an LD2450's zones, counts and settings (its numbers,
  selects and switches), buttons other than identify (restart, update, factory
  reset), locks that want a code, switches, lights and controls in the
  `config` and `diagnostic` categories, entities disabled by default.
- **Lights:** setting the white channel or the cold and warm channels
  directly, flashing, an effect's speed.
- **Climates:** presets, swing, target humidity, and setting both of two
  set temperatures apart.
- **Covers, fans, valves:** a fan's direction and oscillation, stopping a
  valve, the legacy open and close of devices from before API 1.1.
- **Sirens:** tones and volume. **Alarm panels:** arming for a holiday or
  with zones left out, and setting one off from HomeSM. **Media players:**
  next, previous, playing a URL, announcements, and turning them on and
  off.
- **Sub-devices** (ESPHome's `devices:`): their entities are parts of the
  main device, not devices of their own.
- **Devices in deep sleep** show as offline while they sleep.
- **The Bluetooth a proxy hears.** A device with `bluetooth_proxy:` is
  added here for its entities like any other; the advertisements it
  passes on are heard by the [Bluetooth module](bluetooth.md#through-esphome-bluetooth-proxies),
  which keeps a session of its own with the proxy and adds the Bluetooth
  devices it hears as it adds those BlueZ hears.
- **Voice assistants, the device's logs, and actions or states it asks of
  a home automation system** (`homeassistant.*`).
- **Devices that answer the mDNS question only by multicast** are not found
  by the search and are added by address.
- **Of a P1 reader:** what its text sensors say (its DSMR version, the
  meter's identification and equipment id, the M-Bus meters' times), so
  its device is known by its MAC address alone and a new meter behind it
  is not told by a new serial; its other M-Bus meters; a Belgian meter's quarter hour's demand and
  month's peak, which are powers of parts of their own; power failures,
  voltage sags and swells, and its messages. Its tariffs summed are
  verified on the component's documented sensors, not on a device.
