# Writing a module

A device module is a program of its own that speaks the
[module protocol](../contracts/module-protocol.md) to the core. In Rust it is
built on two crates: `homesm-protocol`, the protocol's messages, and
`homesm-modkit`, the module kit, which does the transport, `hello`, the
snapshots and their cursors, subscriptions, gaps, batching readings for up
to 100 ms and the protocol's limits. The built-in modules (`crates/`),
zeesm, the Zigbee module ([Zigbee](../modules/zigbee.md)), zwsm, the
Z-Wave module ([Z-Wave](../modules/zwave.md)), mtsm, the Matter module
([Matter](../modules/matter.md)), thsm, the Thread module
([Thread](../modules/thread.md)), and tssm, the Tailscale module
([Tailscale](../modules/tailscale.md)), are written this way. So is a module of
an administrator's own, which the core connects to and never starts:
[a module of your own](own-module.md) says what such a module may use, and
[the last section](#a-module-the-core-does-not-start) what differs in its
program.

## The kit

```text
let info = ModuleInfo::new("wled", "WLED", env!("CARGO_PKG_VERSION"))
    .offers(&["setup", "remove"])
    .setup(vec![SetupFlow::new("add", "Add a WLED light").purpose(purpose::ADD)])
    .connects(&[connects::LAN])
    .brands(&["WLED"]);
let (notifier, requests, runner) = homesm_modkit::start(info);
tokio::spawn(my_module(notifier, requests));
runner.run(&args).await
```

- **What the module knows it reports through the `Notifier`:** `device`,
  `removed`, `availability`, `reconnect`, `reading` (or `value` for a fresh
  one taken now), `event`, `operation`, `health` and `setup_updated`, and for
  calendars `calendar_horizon` and `calendar_state`. The kit keeps the current
  state for the core's snapshots: a device that goes offline has its readings
  sent as unavailable, and once it is back the ones it has not reported again
  are stale, with what it last said.
- **What only the module can answer arrives as a `Request`:** a command,
  an operation's start or cancel, a set-up conversation's start and steps,
  a removal, a device replaced by another of the module's (`DeviceReplaced`,
  for a module that offers `replace`), a firmware check (`FirmwareCheck`, for
  a module that offers `firmware`), a device to read again because it is
  back after it could not be reached or a person asks (a synced calendar's
  "Sync now"; `RefreshDevice`, for a module that offers `refresh`, at most
  once a minute for a device), a page of a media library, the weather at a
  point or a calendar's events (for a module that offers `library`, `forecast`
  or `calendar`), a backup, the shutdown. Each is answered within 5 s
  (`backup` 60 s); long work is reported afterwards as an operation. The protocol may add requests, so the module's `match` ends
  with `other => other.refuse()`, which answers the core that the module does
  not offer it.
- **What the core sends is read leniently:** a field the kit does not know
  is ignored, so a module keeps working with a core of a later release
  ([module protocol, "Versions"](../contracts/module-protocol.md#versions)).
- **What it logs goes to standard error:** `homesm_modkit::init_logging`
  writes a line per event, which the core keeps among the module's last
  lines (50, the first 400 characters of each) and shows when the module
  fails; `HOMESM_LOG` set to `debug`,
  `trace` or `warn` chooses how many. A line from inside spans starts with
  their names and fields, the outermost first:
  `WARN network{id=office}: cannot open the controller's port error=…`.
  A module that runs several
  networks puts each one's work in a span, and its tasks with
  `in_current_span`, so every line names its network. The kit keeps up to
  256 open spans with 256 bytes of names and fields each, and 32 entered on
  a thread; a span opened past them logs as its parent.

## Building messages

Every message a module builds is made with its constructor and the setters
of its optional fields; the structs are `#[non_exhaustive]`, so a field the
protocol adds later leaves the module's code as it is ([module protocol,
"How a module builds messages"](../contracts/module-protocol.md#how-a-module-builds-messages)).
A setter of an optional field takes the value or an `Option` of it (for a
text, a `&str` or a `String`); `None` leaves the field out. The fields stay
public, to read and to change.

```text
Device::new(id, vec![Identifier::new("mac", mac)], Availability::Online,
            vec![Part::new("main", caps).label(name)])
    .maker("WLED")
    .model(format!("WLED {arch}"))
    .kind("light")
    .network(network_id)
```

| Message | Constructor | Setters |
|---|---|---|
| `ModuleInfo` | `new(id, name, version)` | `offers`, `setup`, `connects`, `brands` |
| `SetupFlow` | `new(id, title)` | `purpose`, `connects`, `networks`, `possession` |
| `Health` | `new(state)`, `ok()`, `starting()` | `detail`, `network`, `networks` |
| `Network` | `new(id, state)` | `kind(kind, title)`, `title`, `detail`, `radio`, `radios`, `channel`, `devices`, `pairing`, `backup`, `control`, `map`, `setup` |
| `Radio` | `new(id, title, state)` | `detail` |
| `Device` | `new(id, identifiers, availability, parts)` | `maker`, `model`, `model_id`, `versions`, `firmware`, `firmware_required`, `kind`, `via`, `part_of`, `network`, `suggested_room`, `suggested_name`, `description`, `local`, `service`, `flow`, `joined_at`, `left_at`, `reconnect` |
| `Identifier` | `new(scheme, value)` | |
| `Versions` | `new()` | `hardware`, `software` |
| `Firmware` | `new()` | `installed`, `update`, `checked_at`, `updating` |
| `FirmwareUpdate` | `new(version)` | `size`, `notes`, `notes_url`, `duration_s`, `sleepy`, `keep_powered`, `may_unpair` |
| `FirmwareUpdating` | `new(op, version)` | |
| `FirmwareRequired` | `new(version)` | `installed`, `name`, `model`, `help_url` |
| `Part` | `new(part, capabilities)` | `kind`, `label` |
| `PartCapability` | `new(capability)` | `with_features`, `with_values`, `with_limit` |
| `Limits` | `new()`, `range(min, max)` | `min`, `max`, `step`, `options` |
| `Reading` | `new(device, part, capability, value, data)`, fresh and taken now | `at`, `quality`, `cause` |
| `Event` | `new(device, part, capability, event)`, taken now | `data`, `at`, `cause` |
| `Operation` | `new(op, state)`, now | `evidence`, `error`, `progress`, `result(name, value)`, `map`, `at` |
| `SetupStep` | `new(flow_id, step)` | |
| `Step` | `form(title, text, form)`, `choice(title, text, choices)`, `waiting(title, text)`, `progress(title, text, progress)`, `done(title, text)`, `error(title, text)` | `text`, `with_link(url, text)`, `with_qr(text, caption)`, `with_table(table)`, `with_copy(text, caption)`, `device`, `firmware_required` |
| `Choice` | `new(id, title)` | `text`, `group`, `description`, `firmware_required` |
| `Table`, `Column`, `Cell` | `Table::new(columns)` and its `push(row)`, `Column::new(id, title)`, `Cell::text`, `number`, `duration`, `status` | `Column::key` |
| `BackupResult`, `BackupFile` | `new(files)`, `new(path, bytes, sha256)`; `homesm_modkit::copy_for_backup` makes both for a folder of small files, leaving out its `private/` folder (`homesm_protocol::PRIVATE_DIR`), which is in no backup | |

What the core sends a module has constructors too, for the module's tests:
`CommandParams::new(op, device, part, capability, command)` (no arguments, a
deadline of 5 s, the system as its cause) with `args`, `arg`, `deadline_ms`
and `cause`; `OperationStartParams::new(op, kind)` with `device`,
`duration_s` and `options`; `FirmwareCheckParams::new(op)` with `device`;
`SetupStartParams::new(flow)` with `language`,
`network`, `device`, `possession` and `client_address`;
`SetupStepParams::new(flow_id, input)`.

**A device that joins or leaves its network** is sent again with
`joined_at` or `left_at` (milliseconds since 1970), through the
`Notifier`'s `device`: `.left_at(now)` and `Availability::Offline` when it
announces leaving, `.joined_at(now).left_at(None)` when it joins again.

**The network a request is for** is read with `network_id()`: a set-up
conversation's (`SetupStartParams`, for a conversation a network lists in
its `setup`) and a pairing window's (`OperationStartParams`, its
`options.network`). A module with several networks uses it; with one it may
ignore it. A firmware update's version is read with `firmware_version()`
(`options.version`). The address of the person's device on the home
network, when the core gives it, is read with `client_ip()`
(`SetupStartParams`), and whether a conversation offered with
`possession(possession::ON_REQUEST)` must add only what the person just
showed with `possession_asked()`
([module protocol](../contracts/module-protocol.md#who-holds-the-device)).

A module that matches what the core sends has an arm for what it does not
know: the kinds of long operation (`OperationKind`) and the reasons for a
shutdown (`ShutdownReason`) may grow, like the requests.

## Signing in to a maker's cloud

A module for a maker's cloud signs the person in on the maker's own page
and keeps the tokens; the crate `homesm-oauth` holds what these modules
share, so each does it the same way:

- **On the maker's page, by OAuth 2.0** (`homesm_oauth::oauth`). Where the
  maker offers the device flow (RFC 8628), the step shows the code the
  person enters, the maker's address as the step's `link` and as a QR
  code; its Next asks the maker once whether the code was entered
  (`App::device_ask`), as nothing polls. Otherwise the authorization code
  with PKCE (RFC 7636, `S256`): the step's `link` is the maker's sign-in
  page (`App::start`), and the maker sends the person on to HomeSM's
  page at the registered redirect address, which shows the code. The
  person pastes the code, or that page's whole address, into the step's
  one field; `read_answer` takes the code out and checks the sign-in's
  `state` when the address carries it, and `App::exchange` trades it for
  tokens with the verifier.
- **What the project registers** with each maker (a client id, a secret where
  the maker needs one, the redirect address) comes from configuration:
  `HOMESM_<MODULE>_CLIENT_ID` and the like, set when HomeSM is built, with
  the same variable at run time taking precedence (`homesm_oauth::setting`).
  A build without a client id offers the flow, which says that signing in is
  not available and asks the maker nothing. Each module's page says what
  HomeSM must register.
- **The tokens** are kept in `secrets.json`, readable by the module's user
  only (`homesm_modkit::files::write_private`), and never logged:
  `homesm_oauth::Secret` shows none of its value. The module's user is the
  user the core runs as, so mode 0600 keeps the machine's other accounts
  out, not other modules. The access token is renewed on an exact timer
  before it ends (`Tokens::renew_at`); a renewal the maker refuses
  (`TokenError::Refused`) makes the module's health `degraded` with "Sign in
  again", and anything else is tried again later.
- **A service that needs the internet** has its module in the core's list
  of such modules (`NEEDS_INTERNET` in `homesm-core`'s `host.rs`), so a
  rule that uses one of its devices is marked as needing the internet
  ([rules](../contracts/rules.md#where-it-runs-what-it-needs)).
- **Tests** run the module against fakes of the maker's published
  interface: `homesm_oauth::testing` (feature `testing`) has a fake HTTP
  server, whose answers each test writes, and a fake core.

## Energy totals

The core counts an `energy_meter`'s `imported` as the home's use, a home
battery's aside, so a module gives `imported` only energy drawn, and each
energy once; energy out is `exported`, which is never counted as use. A
home battery's own part (with `energy_storage`) has what charged it as
`imported` and what it discharged as `exported`, as the
[capabilities](../contracts/capabilities.md#energy-gas-water-and-heat)
say. Gas, water and heat are never an `energy_meter`'s: each has a meter
of its own. These rules hold for every module that maps a device's energy
(ESPHome's sensors, the MQTT discovery format, Zigbee2MQTT's exposes,
Shelly's counters, Z-Wave's and Matter's meters, the P1 module's M-Bus
meters, BTHome's objects):

- **Energy out is `exported`.** A total of energy returned is an
  `energy_meter`'s `exported`, never a reading: of a device's own fields,
  those its maker names so (Shelly's `ret_aenergy` and `total_act_ret`,
  Zigbee2MQTT's `produced_energy`, Z-Wave's export rate, Matter's
  `CumulativeEnergyExported`); of totals named by the person or another
  program, those `counts` gives as returned. A vehicle's energy to the home
  (V2H) is the charger part's `exported`.
- **Pairs.** A returned total and a drawn total of one device (ESPHome: one
  device or sub-device; the discovery format: one discovery device;
  Zigbee2MQTT: one device and its endpoint) are one part's `imported` and
  `exported` when both are meters of their way (by `among` within each
  way, so a tariff's or a phase's share of a whole is no pair of its own)
  and their words differ only by words of direction (`pairs`): every word
  of the returned total that the drawn one lacks is a word of energy out,
  and the drawn total has at most one word of its own, one that tells no
  energy from another or a total's. A word of a source (the sun, PV,
  photovoltaics, a yield, generation, production) is no word of direction:
  a returned total whose own words are only such words pairs only with a
  drawn total whose own word is one of energy used (consumed, import,
  bought, Bezug, Verbrauch, afname…). So "Energy Consumed" and "Energy
  Produced", "Grid import" and "Grid export", "Grid Consumption" and "Grid
  Feed-in", "Energie Bezug" and "Energie Einspeisung", "Total energy" and
  "Total energy returned" pair, and "Grid import" and "Solar yield",
  "Grid energy" and "Solar energy", "Energy" and "Solar Energy" or "Total
  Power" and "Solar Power" (a monitor's two channels) do not.
  Where two could pair with one drawn total, the first in the device's
  order pairs (`pair_up`). A returned meter that pairs with none is a part
  of its own whose `energy_meter` holds `exported` with no `imported`
  reported, never a made-up 0.
- **Power.** Power is positive into the part. A power whose words say
  energy out (power produced, returned, fed in) is its part's power with
  its sign turned (power = −value). Where a part has a power drawn and a
  power returned whose words pair as totals do, both given as positive
  numbers, its power is drawn less returned, sent when either changes,
  each one's last value held, and nothing until both have been heard once.
  A power out that pairs with none joins a part of energy out alone only
  where that part's total shares a word of the power's (`shares_words`:
  "PV1 Power" and "Total PV Generation"), else a part with no energy
  meter and no power, else a part of its own: never a meter of energy
  drawn's, a net register's or one of energy out of other words. A signed
  power is passed as the device gives it.
- **A home battery.** A battery's charge and discharge (`counts` gives
  them as stored; `discharges` tells which way each goes) become a
  battery's part only when the device also gives the battery's level (a
  battery percentage on the same device, which then is that part's
  `energy_storage.level`): the charge is the part's `imported`, the
  discharge its `exported`, and a power whose words name the battery
  (`names_a_battery`) its power; on such a device a battery's energy out
  or power out ("Battery Energy Out", "Battery Power Out") is its
  discharge. `energy_storage.state` is the device's own state where it
  gives one the module can read, else it comes from the battery's power
  only where the words say its way: with a charge and a discharge power,
  `charging` above zero, `discharging` below it, `idle` at zero; with a
  charge power alone `charging` while it is above zero, with a discharge
  power alone `discharging` while it is above zero, and no state
  otherwise. Otherwise no state is reported. Without a level, the
  battery's totals are readings, since a battery's charge on a part
  without `energy_storage` would be counted as the home's use.
- **Gas, water and heat.** Each meter of gas, water or heat of a device
  (ESPHome: of a device or sub-device) is a part of its own, `gas`,
  `water` or `heat` (`gas_2`, `water_2`… for a second meter of one kind,
  as the P1 module names them), of the kind `gas_meter`, `water_meter` or
  `heat_meter`, never beside electricity; a device whose totals are all of
  one such meter, with no energy drawn or out and no part of a thing a
  person controls (`control_kind`: a light, a switch, a plug, a valve, a
  thermostat, a lock, a cover, a fan…), has that meter's kind, where the
  module gives kinds. Its values are in litres, Wh, W, litres a minute and
  °C:
  - a total that `counts` gives as heat or gas (`HeatOrGas`) is the gas
    meter's `energy` when its words name the gas as `counts` reads it
    (`names_gas`: "Gas consumption", "Erdgas", "Consommation de gaz"),
    else the heat meter's `energy` (heat made or metered, district
    heating's, and a total in MJ or GJ whose words name no gas); in Wh,
    kWh, MWh, MJ (277.778 Wh) or GJ (277,777.78 Wh) (`watt_hours`); energy
    of the device class `gas` is the gas meter's;
  - a volume total of the device class `gas` (ESPHome's and the discovery
    format's) is the gas meter's `volume`, of the class `water` the
    water meter's, from L, m³ (1,000 L), ft³ (28.316846592 L), CCF
    (2,831.6846592 L) and US gallons (3.785411784 L) (`litres`). On a
    device with a heat total, a volume of the class `water` or `volume` is
    the heat meter's `volume` unless its words name water and no heat
    (`meters_named` gives water alone), so a heat meter's unnamed "Volume"
    is never the home's water; any other volume stays what it is;
  - the totals of one value of one meter are weighed by their names with
    `among_after` (the meters kept from before): only its meters are
    meters, a share or a second total of the same ("Water" beside "Water
    total") is a reading; a total joins the first meter of its kind that
    lacks its value, one its meter cannot be without (a gas meter's volume
    or energy, a water meter's volume, a heat meter's energy) else opens a
    meter, and any other is a reading. A gas meter that counts only energy
    lists `volume` and never reports it. Each meter keeps its part while
    the total it was made from is there and still that meter's, and a
    reading of such a total its own (ESPHome's file keeps what each total
    was and its part, a discovery device's plan before its binds); a new meter
    takes the next free part;
  - a flow (`volume_flow_rate`, from m³/h, L/h, L/min, ft³/min and US
    gallons a minute: `litres_a_minute`) is a meter's `flow` by its words
    first (`meters_named`): when they name a meter, the one of those the
    device has if it has exactly one, else none; when they name none, the
    device's one meter of gas, water or heat; a flow whose meter is not
    known stays what it is (a reading, where the module reads one);
  - on a device with a heat total, a power whose words say heat power
    with no word beside it of electricity or of its use, or whose words
    name a heat meter's or district heating's heat with no word of
    electricity beside them, as `counts` reads heat (`heat_power`: "Heat
    power", "Wärmeleistung", "Heat meter power", "District heating power
    consumption"; "Heat Power Consumption", "Heating power input" and a
    heat pump's power are electricity), is the heat meter's `power`, and
    a temperature whose words name the circuit's supply or return (`side`:
    "Flow temperature", "Vorlauf", "Return temperature", "Rücklauf") its
    `supply_temperature` or `return_temperature`; on a device with a water
    total, a temperature whose words name water and no heat is the water
    meter's `temperature`. A measurement joins only a meter that lacks
    its value; anything not placed so stays what it is.

  Modules whose devices say the medium themselves map it by that: Z-Wave
  by the meter type, the P1 module by the M-Bus device type, BTHome by its
  gas, water and volume flow objects, Zigbee2MQTT by the exposes its
  device pages name (`gas`, `water_consumed`, `flow`, `flow_rate`).
- **A net register.** A total that can go down and counts both ways in
  one register (the discovery format's `state_class: total` energy in
  Wh or kWh, ESPHome's state class `total`), where `counts` gives it as
  drawn or returned, `period` finds no period and it is no battery's
  (`names_a_battery`, `discharges`: a battery's total that can go down is
  a reading whatever the device's level, never a net register on a part
  with no `energy_storage`), is its part's
  `energy_meter` `net`: the part reports neither `imported` nor
  `exported` of it, the core splitting it (a rise drawn, a fall
  returned). One that `counts` gives as returned ("Energy export", "Solar
  yield") rises with what went out, so it is sent turned (`net` = −value).
  A net total joins a part with no other energy meter, never
  pairs with another total, is never summed with tariff shares, and is
  weighed by `among` among the device's net totals alone (a share of a
  whole or a second total of the same is a reading). Beside a meter of
  energy drawn and one of energy returned that pair, a net total of their
  words (`net_of`: once the words of direction, of a register both ways,
  net, netto, saldo…, and those that tell no energy from another are set
  aside, its words are theirs: "Net energy" beside "Energy import" and
  "Energy exported") is their energy, a reading, never a second meter; on
  a P1 reader every net total is a reading.
- **Readings.** A count of an hour, a day, a week, a month or a year (which
  starts again: `period`, whatever else the words say), a total of the
  state class `total` that is no net register (a battery's, heat or gas,
  a period's) and a total that can go down otherwise are a
  `reading` of their own (`energy_total`, `volume_total`), never an
  `energy_meter` and never a meter of gas, water or heat, where the module
  reads their unit as a reading's: such a total of the discovery format's in
  ft³, CCF, US gallons, MJ, GJ or MWh, units it reads only for a meter, is
  left out, and so is one of ESPHome's of gas or water. ESPHome and
  Shelly give no device the kind of a solar inverter or a home battery;
  the MQTT module gives an inverter OpenDTU announces the kind
  `solar_inverter`.
- **Kinds by place, phases and strings.** A part a module knows sits at
  the home's connection to the grid is of the kind `grid_meter`, and so is
  its device where the device is that meter: the P1 module's `grid` part
  and device, an ESPHome P1 reader's grid part and device. A meter whose
  place the module does not know stays a `power_meter` (Shelly's Pro 3EM
  and Pro EM), and a part that measures the home's whole use is a
  `home_meter` only where it is measured. A meter's phases are parts of
  power alone with no kind of their own (the P1 module's `l1` to `l3`, an
  ESPHome P1 reader's, a Pro 3EM's), beside one part that counts its
  electricity; where a P1 reader shares its ESPHome device with another
  meter of electricity, its phases' values are readings, never a
  consumer's power. An inverter's panel strings (OpenDTU's DC inputs) are
  parts of their own with readings of their power, voltage and current,
  never a power measured or an energy meter.
- **Balcony solar.** A plug between a balcony inverter and a socket
  reports what it measures. One that counts both ways (a Shelly with
  `ret_aenergy`, its power below zero while the inverter gives) gives the
  energy produced as `exported` and needs only the solar role; one that
  counts one way gives it as `imported` with a positive power, and the
  person gives its part the solar role with `invert` (the part's energy
  settings).

Of totals a module did not define itself, `counts` tells by their words
what they count: energy a device says was returned, produced, exported,
fed in, injected or sold (and "received", a meter's word for energy out,
unless the grid or "from" follows it; "out" as a word of its own that no
number follows and no outlet comes before, its number between them or not,
so "Out 1 energy", "Socket out energy" and "Relay 1 out energy", a relay's
and a strip's outputs, are drawn) is energy out; a battery's charge or
discharge named among them (an inverter's "Total Battery Charge",
"Battery energy in" as smart-home energy pages name it, an import or
an export with the battery's word right before it, numbers, "lifetime" or
"total" between them or not, and after a battery's own word (battery,
Batterie, Akku, a word that ends in one, "Thuisbatterij", or a store of
electricity, "Hausspeicher", but no brand's) also a word of energy or
"DC", "Battery Import", "Battery 1 Lifetime Import", "Battery Export",
"Battery Energy Import", "Battery DC import", while a place, a brand's
word before a word of energy or any other word before it makes it the
site's or the home's, so "Powerwall Site Import", "Powerwall Energy
Import" and "Battery AC import" are drawn and "Powerwall Site Export"
returned; "Grid to battery energy"; a store of electricity named with no
word of a battery, "Hausspeicher Ladung", "PV-Speicher Ladung", where a
bare "Speicher", a store of heat or water, "Pufferspeicher Ladung", and a
store in a compound with heat, "Nachtstromspeicher Aufladung",
"Stromspeicherheizung", name none; "Powerwall discharge"; and a discharge
with no battery named whose word stands alone or begins a compound with a
word of energy, "Discharged energy", "Entladeenergie", but not
"Purkupuhallin" (an exhaust fan), as a discharge is never a load; the
charge stems lade, laad, ladd and lading count at a word's start, right
after a prefix of charging up (op, opp, up, upp, auf, re: "Batteri
opplading", "uppladdad") or right after a word of a battery or a store,
"Akkuladung", never after other letters, "Battery Blade"; a thing that
draws beside it, a pump, a fan, a lamp or a dehumidifier, makes it none,
"Speicherladepumpe", and a loss is use, "Akku Ladeverlust", "Batteri
ladetap") is a battery's; a vehicle's battery is no home storage, nor is a
bike's, a scooter's, a mower's, a robot vacuum's, a power tool's, a
laptop's or a phone's, so "Car battery in energy", "EV battery energy
in", "E-bike battery charging energy" and "Laptop battery charge" are
drawn, and its discharge, "EV battery discharge energy", is energy it
gives the home, energy out, as are a vehicle's, a wallbox's or a charger's
discharge with no battery named, "Wallbox discharged energy", and V2H,
V2G, V2L or V2X, written as one word (a version's "v2" beside a word,
"Grid Energy v2", is none), with a word of energy out beside it (a
discharge, out, output, an export, fed in, supplied, delivered, to the
home, the grid or a load, into the grid or to it in the languages read,
"ins Netz", "au réseau", "do sieci", from the car or the vehicle, "V2H
Entladeenergie", "V2G Energie ins Netz"; a place with no direction, "Grid
V2G energy", is none) or nothing beside it but whole words of energy, a
total, a unit ("in" right before it) and numbers, "V2H energy", "V2H
Energie in kWh"; a compound that starts as energy's is judged by its rest,
"V2H Energieexport" out and "V2H Energieverbrauch" drawn; any other word
beside it makes it drawn, "V2H Netzbezug", "V2H Ladeenergie". Electricity
is the default, as a load not counted cannot be seen on the Energy page:
`counts` takes a total for heat or gas only in MJ or GJ, whatever its
words (ESPHome and the MQTT module read energy in MJ and GJ only as heat
or gas), or when its name names the heat or the gas measured and no word
beside it makes it electricity, in the languages read. Beside heat made
("Heat energy", "Thermal energy", "Heat output", "Wärmeenergie",
"Warmte-energie", "Lämpöenergia"…), which electricity may have made, a
word of electricity or of its power, of
electricity used (consumption, used, input) or of a thing that heats (a
baseboard, a floor or an underfloor, an auxiliary, emergency or back-up
heater, a heat strip or lamp, an infrared panel, an immersion heater, a
heater, a radiator, a printer, a dryer, a boiler, a furnace, a stove, a
fire, a sauna…) makes it that thing's electricity. Beside the heat a heat
meter counts or district heating delivers ("Heat meter", "Heat quantity",
"District heating", "Wärmemenge", "Fernwärme", "Kaukolämpö"…) or gas ("Gas
consumption", "Gas meter", "Natural gas", "Gasverbrauch", "Consommation de
gaz"…), what is used is heat or gas used, whatever it went to: only a word
of electricity or of its power makes it electricity. So "Baseboard heat
energy", "Underfloor heat energy", "Heat Energy Consumption", "Gas dryer
energy", "Gas boiler", "Garage heat" and "Heat recovery energy" are drawn,
"Heat pump energy" is drawn and "Heat pump heat energy" is heat, and "Gas
meter consumption", "Gasverbrauch Therme" and "Fernwärme Verbrauch" are gas
and heat.
A device with a total of the whole beside the same total per phase or per
tariff has one meter of each way, the whole; its phases and tariffs are
readings, and so are the same totals of a device's parts that are devices
of their own (ESPHome's sub-devices) beside a total of the whole on the
device. Without such a total, each phase and each tariff is a meter, and so
is each channel with words of its own (a separate circuit) and each such
part's total (two circuits are two meters). Two totals of the same energy
(a plug's energy since its start and its total) are one meter. A meter once
laid out stays on its counter while that counter exists and is still taken
as energy of its way: a total a device announces later beside the totals it
counted is a reading, so no meter starts to read another counter. A change
of the word lists can move a meter on a device laid out before it, and a
discovery-format device keeps its plan when a new plan would drop
one of its parts; removing and adding the device lays it out afresh. A
module that maps totals it did not define itself (another program's
sensors) reads their words with `homesm_modkit::energy`: `counts` tells
drawn energy from energy out, a battery's and a period's count and heat or
gas by the words of a total's id and name and by its unit, in the
languages these devices are set up in, read without accents; `among`
tells, by their names, which of a device's totals of one way is its meter
and which are a share of a whole or the same energy as another;
`among_after` does so for a device laid out before, given which totals were
its meters then, so that a meter goes on reading the counter it read when
the device announces more totals beside it (a meter that read another
counter would make its value jump); `whole_of` tells whether a total of
the whole of a device is the whole of which another's total is a share;
`pairs` and `pair_up` tell which returned meter is which drawn meter's
other way; `discharges` tells which way a battery's total or power goes;
`names_a_battery` whether a name names a home battery; `period` whether a
total starts again; `phase` finds the phase a value is of (`L1`, "Phase
A", "Faza L1", and R, S, T after a word for a phase: "Fase R");
`names_gas` whether a total that is heat or gas is a gas meter's, by the
lists `counts` reads; `meters_named` which meter of gas, water or heat a
flow, a volume or a temperature names (gas, water, heat or heating, in
the languages read: "Gas flow", "Wassertemperatur", "Heizkreis Volumen");
`heat_power` whether a power is a heat meter's; `side` whether a
temperature is a heating circuit's supply or return; `watt_hours`,
`litres` and `litres_a_minute` the factors of the units devices write;
`net_of` whether a net register is the energy of a pair of meters drawn
and returned; `shares_words` whether a power and a total share a word
that tells their energy apart (where a power out with no pair goes);
`control_kind` whether a kind is of a thing a person controls.
The module's page says which of its values it reads so.

## What else a module does

Its own device or ports, its memory cap, its data folder and
its backup, and never a name, a room or a right: [module protocol, "What a
module must also do"](../contracts/module-protocol.md#what-a-module-must-also-do).

What it keeps in its data folder it writes with `homesm_modkit::files`
(`save_json`, `write`, and `write_private` for keys, tokens and passwords, of
mode 0600): whole into a new file, on the disk, then renamed over the old one,
so that a power cut leaves the old file or the new one, never an empty one. A
test in that file fails for a module that writes and renames a file itself.
Each write wears the flash and holds the module's thread until the disk has
it, so a module writes when something changed, and what changes all the time at
most once in some minutes and at shutdown.

The kit has more behind features, each off unless a module turns it on:
`https` (HTTPS to services on the internet, and `local`, HTTP to machines on
the home network), `pictures` (a camera's still pictures, served on this
machine only) and `xml` (a reader of small XML documents, with a limit to how
deep they nest).

How it is tested against the core: [the test set-up](test-setup.md) and
[the simulated module](simulated-module.md).

## A module the core does not start

A module the core starts gets `--endpoint`, `--data` and `--memory-mib`
from it and ends when the core's pipe on its standard input closes. A
developer module ([module protocol](../contracts/module-protocol.md#a-developer-module))
and a module a service manager runs are started by someone else, and their
program is written for that:

- **`--service`** among its arguments (`Args::service()`): the program does
  not watch its standard input, runs until it is stopped, and keeps its
  socket for the core, which connects and connects again. The kit's runner
  takes a new connection in place of the one before, and
  `Runner::core_subscribed()` tells a module that should do nothing while
  no core listens.
- **`--endpoint`** is the socket the person names: for a developer module
  the one in the core's folder `developer`
  ([running](../running.md#a-program-of-your-own-as-a-module)), never one
  in the folder of HomeSM's own modules.
- **`--core-uid <number>`** where the program runs as another user than
  the core: the kit accepts a connection only from its own user, from that
  one and from root.
- **`--data`** is a folder of the program's own. The core makes none for a
  developer module and never asks it for a backup.
- **`hello`** must carry the id the module was named with to the core;
  `ModuleInfo::new(id, ..)` is where a kit module says it.
- **`--memory-mib`** is the person's to give or to leave out: the core
  holds a developer module to no cap.

The [module template](https://github.com/homesm/homesm-module-template)
does all of this, starts a HomeSM with a simulated home and the module
attached (`tools/run.sh`), and brings sample service files for systemd and
for an SMHUB.
