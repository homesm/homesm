# Solar inverters and home batteries

The module `solar` ("Solar and batteries") reads solar inverters, hybrid
inverters, the grid meters beside them and home batteries on the home
network, through their makers' own local interfaces, with no cloud
service:

- **SunSpec** over Modbus TCP: the inverters, meters and batteries of the
  makers that offer SunSpec's information models;
- **Fronius** over its Solar API v1;
- a **Tesla Powerwall 2** or Powerwall+ through its Backup Gateway's local
  API;
- **Huawei** SUN2000 inverters over Modbus TCP, with their power meter and
  LUNA2000 battery;
- **Sungrow** hybrid inverters (SH) over Modbus TCP, with their battery.

It is a role of the HomeSM executable (`homesm module solar`) and speaks
the [module protocol](../contracts/module-protocol.md). It offers `setup`
and `remove`, and one set-up flow, `add` ("Add a solar inverter or
battery"), which "Add a device" › Wi-Fi or cable opens from the brands
SunSpec, Fronius, Tesla Powerwall, Huawei, Sungrow, SMA, SolarEdge and
KOSTAL. It reads and controls nothing: a command is refused.

## Where it belongs

Each source is a machine on the home network that answers when asked and
needs no account but, for a Powerwall, its own password: a small
integration for the local network, built into HomeSM's program and run as a
process of its own, by the rules of
[architecture.md, "How many, and where each kind lives"](../architecture.md#how-many-and-where-each-kind-lives).
Every source behind one address (several SunSpec inverters behind one
gateway, each with its own unit id) is read in turn by one task over one
connection, one request at a time, with the pause its device needs; a
source that does not answer holds up no other address. The Modbus TCP
client is the module's own (holding and input registers, 16 and 32 bits,
signed and unsigned, both word orders, 32-bit floats, text, scale
factors): the described-devices module's client is private to that module
and reads what its descriptions name, so neither depends on the other.

evcc's grid, solar, battery and home values come through the [EV
chargers module](charging.md), as one device of its own. An inverter, a
battery or a grid meter that this module reads and evcc reads too is two
parts for one thing: give the role to one of them, and answer "Not this
one" to the other's question (or exclude it), so that it is counted once.

## The devices

One device per thing a source has, with the kind that suggests its role.
An inverter with a battery behind it is a hybrid: one device, with a part
per stream, each of its own kind
([capabilities](../contracts/capabilities.md#energy-gas-water-and-heat),
"Solar inverters, batteries and hybrid inverters"):

| Thing | Kind | Device id | Parts |
|---|---|---|---|
| A meter at the grid point beside an inverter that is no hybrid: Fronius's at the feed-in point, Huawei's power meter, Sungrow's meter | `grid_meter` | `solar_<source>_meter` | `main` |
| A SunSpec meter, whose place its models do not tell (the grid point or a circuit) | `power_meter` | `solar_<source>_meter` | `main` |
| An inverter | `solar_inverter` | `solar_<source>_inverter` (Fronius's `_inverter_<n>`) | `main`; its strings |
| A hybrid inverter: SunSpec's, Fronius's, Huawei's or Sungrow's with its battery | `solar_inverter` | `solar_<source>_inverter` (Fronius's `_inverter_<n>`) | `solar`, `battery`; `grid` where the inverter has its own meter at the grid point (Fronius, Huawei, Sungrow); `ac` where the source gives its AC output's total (SunSpec, Fronius, Huawei); its strings |
| A Powerwall, through its gateway | `solar_inverter`; `home_battery` while it has no solar | `solar_<source>_powerwall` | `grid` (the site), `solar` (once it produced), `battery` |
| A home battery alone: a SunSpec unit with a battery model and no inverter model, a Fronius battery whose inverter cannot be told | `home_battery` | `solar_<source>_battery` | `main` |

`<source>` is eight letters and digits HomeSM gives the source when it is
added. The identifier is `serial` with the thing's own serial number where
the source gives one (a hybrid's the inverter's, a Powerwall's the
gateway's), else `vendor` `solar:<source>:<key>`. Maker, model and
software version are the source's: a hybrid's and a Powerwall's those of
the inverter or gateway, a battery's or meter's own not kept. Every device
says it is reached at home (`local`). The person confirms each part's role
once, as the Energy page asks; the module sets no role.

| Part | Kind | Capabilities |
|---|---|---|
| a meter's `main`; a hybrid's or a Powerwall's `grid` | the device's; `grid_meter` | `power_measurement`; `energy_meter` once the source gave a total (with `exported` once it gave the total returned) |
| an inverter's `main`; a hybrid's or a Powerwall's `solar` | the device's; `solar_inverter` | `power_measurement`; `energy_meter` with `exported` once the source gave its yield (and `imported`, its own draw, where the source counts one) |
| a battery's `main`; a hybrid's or a Powerwall's `battery` | the device's; `home_battery` | `energy_storage` (`level`, `state`; `capacity`, `reserve`, `mode` once given); `power_measurement` where the source gives the battery's power; `energy_meter` with `exported` where it gives the charge and discharge totals |
| a hybrid's `ac` | none of its own | `reading` (`energy_total`): what the AC output gave out in all |
| `pv1`, `pv2`… | none of their own | `reading` (`power`): what the string gives, in whole watts |

A hybrid's and a Powerwall's parts carry their kind and a label ("Solar",
"Battery", "Grid", "AC output"); a string the source's name for it
("PV1") or "String 1".

**A hybrid.** Its AC output carries its battery's charge and discharge,
which are counted at the battery: so its `solar` part is its panels' side
(the DC side where the source tells it, else the AC side less the
battery's), and its AC output is a reading, never an energy meter, so
that the battery is not counted again in it. Its meter at the grid point
is its `grid`. An inverter without a battery keeps its device, and a meter
beside it is a device of its own, as is every meter that is not a
hybrid's own (a SunSpec meter model, on any unit). An inverter found to
be a hybrid later (its battery read for the first time) is described by
its parts from then on. A meter or battery device made before, which the
hybrid takes in as its part, is offline from that read on, with no
readings, and is never said to be online again (after a restart it is
described offline): health names it, and it can be removed, its role
moved to the hybrid's part with `POST /energy/roles/replace` (the Energy
page's replace, [API](../contracts/api.md#energy)).

**Strings** (an inverter's MPPT inputs) are readings: the inverter's
`main` or `solar` part holds what they produced together, and a string is
never a power measurement or an energy meter of its own, so it is never
counted beside it.

**Signs.** Power is positive into the part, whatever the maker's own
convention, which each source's section names: a grid meter's while the
home draws, an inverter's below zero while it produces, a battery's while
it charges. A string's reading is what it gives, in whole watts, above
zero while it produces.

**Totals** are lifetime counts only, in Wh: a grid meter's drawn
(`imported`) and returned (`exported`), an inverter's yield (`exported`),
a battery's charge (`imported`) and discharge (`exported`), a hybrid's AC
output (its `ac` reading). A count of a day, a month or a year is never
read. A total that is not given leaves its part with power alone.

**A battery's store:** `level` from its state of charge; `capacity` in Wh
where the source gives the usable capacity; `state` from the source's own
state where it gives one, else from the battery's power (`charging` above
10 W, `discharging` below −10 W, `idle` between, `full` at 100 % and
`empty` at 0 % while idle); `reserve`, the level kept for a power cut, and
`mode`, the maker's mode in its own words, where given.

**The home's use** is never taken from a source: a gateway's or an
inverter's figure for it (Fronius's `P_Load`, Tesla's `load`, Huawei's and
Sungrow's load power) is worked out from the others, as the core's balance
works it out, and measured by none of them. So no device of this module
has a home use meter (`home_meter`, a hybrid's `load`).

## Adding one

"Add a solar inverter or battery" asks which it is: a SunSpec inverter,
meter or battery; Fronius; Tesla Powerwall 2 or Powerwall+; Tesla
Powerwall 3, which ends saying that a Powerwall 3 has no local API on the
home network, so it cannot be read there; Huawei SUN2000; Sungrow hybrid
inverter. Huawei asks the way in (through its SDongle, or the inverter's
own network), Sungrow too (through its WiNet-S dongle, or the inverter's
LAN port). Then a form: the address (with `:port` where it is not the
maker's), the Modbus unit id for SunSpec, Huawei and Sungrow (the maker's
default given), and a Powerwall's customer password.

The module then reads the source once, with a connection of its own (the
address's task waits meanwhile), and ends with it added, saying what it
has ("Fronius Symo GEN24 10.0, the SunSpec device at 192.168.1.60:502,
unit 1: its meter and its hybrid inverter with its panels, its battery and
2 strings. Its power is read every 5 seconds and its totals every
minute."; a Powerwall: "its Powerwall with its grid meter, its panels and
its battery"), or shows the
form again with what went wrong: nothing answers at the address;
something answers, but not as that maker's device does (no SunSpec map,
another web server, another device's registers); a Powerwall refused the
password, or takes no sign-in for some minutes after too many. A source
already added (the same maker, address and unit id) is said to be here; a
Powerwall added again takes the password given now.

## SunSpec

Modbus TCP, port 502 unless given, the unit id asked (1 unless given).
The map is found by its "SunS" mark (0x5375, 0x6E53) in the holding
registers at 40000, then 0, then 50000, and walked model by model (an id,
a length, its points) to the end mark 0xFFFF, at most 64 models. A header
past the last register, or one the device says is not there (exceptions
1 to 3), ends it. A request it answers "failed" or "busy" (4 to 6) is
asked again in place after 1 s, 2 s and 4 s; past that, and for a
gateway's 10 and 11, it is a missed read, which keeps the map found
before (at the set-up, the form comes back). The map is walked again after
the device says a model's registers are not there. The points, by their offsets from the
first register after a model's id and length, as the SunSpec Alliance's
model definitions give them (github.com/sunspec/models, `json/`):

| Model | Points read | Goes to |
|---|---|---|
| 1, common | Mn (0, 16 registers), Md (16, 16), Vr (40, 8), SN (48, 16) | the first thing's maker, model, version and serial; the others' maker |
| 101, 102, 103 | W (12, int16) with W_SF (13); WH (22, acc32) with WH_SF (24) | the inverter's power, turned (below zero while it produces); `exported`; a hybrid's `ac` reading (below) |
| 111, 112, 113 | W (20, float32); WH (30, float32) | the same |
| 160, MPPT | DCW_SF (2), DCWH_SF (3), N (6); each module of 20 registers from 8: IDStr (1, 8 registers), DCW (11, uint16), DCWH (12, acc32) | the PV modules: the strings `pv1`, `pv2`…, a reading of their DCW, labelled IDStr; a hybrid's storage modules: its battery (below) |
| 201–204 | W (16, int16) with W_SF (20); TotWhExp (36, acc32), TotWhImp (44, acc32) with TotWh_SF (52) | the meter's power, read as positive while the home draws; `exported`, `imported` |
| 211–214 | W (26), TotWhExp (58), TotWhImp (66), float32 | the same |
| 802, battery | WHRtg (1) with WHRtg_SF (51); SoCMax (5), SoCMin (6), SoCRsvMin (8), SoC (9) with SoC_SF (54); ChaSt (14); State (20, 99 a fault); W (45) with W_SF (61) | `capacity`: the nameplate WHRtg's share between SoCMin and SoCMax, none without both; `reserve`, `level`; `state`; `fault`; the battery's power, read as positive while it discharges and so turned |
| 124, storage | MinRsvPct (5) with MinRsvPct_SF (19); ChaState (6) with ChaState_SF (20); ChaSt (9) | `reserve`, `level`, `state`, where model 802 gives none |

**A hybrid** (a unit with an inverter model and a storage model, 124 or
802, or with modules of model 160 named for a battery's charge or
discharge: StCha, StDisCha and the like; failing names, modules 3 and 4
of four on a unit with a storage model, when both have no label at all,
as a Fronius GEN24 lays them out; a labelled module, "PV3", "DC 3",
"Input 3", is a string) is one device, its battery its `battery` part.
Its AC output carries the battery's charge and discharge, which are
counted at the battery: so its storage modules are no strings, and model
101–103's or 111–113's WH is its `ac` reading. The battery's power is
model 802's W where it gives one, else the charge module's DCW less the
discharge module's (positive while charging), and its `imported` and
`exported` the charge and discharge modules' DCWH, as model 802 gives no
totals. With the battery's power known that way, its `solar` part is its
PV modules' DC side where model 160 has them (its power less than 0 by
their DCW, its `exported` their DCWH where every PV module gives one,
else none); with model 802's W and no model 160, its AC power less the
battery's, and no total; with the battery's power not known, its AC
power and no total. Without a battery, model 101–103's or 111–113's power
and WH are the inverter's `main`. A unit with a storage model and no
inverter model is a battery alone. A meter model on the unit is a device
of its own, a `power_meter`: its models do not tell where it sits.

ChaSt's words: 2 empty, 3 discharging, 4 charging, 5 full; 1 (off), 6
(holding) and 7 (testing) are idle. 32-bit values come with their high
word first. A point the device does not have reads as SunSpec's "not
implemented" and is left out: int16 0x8000, uint16 0xFFFF, acc32 0, a
scale factor 0x8000, a float that is not a number. An acc32 that wraps
past 2³² is sent as it reads; the core counts its new start. A unit with
no inverter model, no meter model and no battery model is no source.
Several inverters behind one address are added each with its unit id, and
read over one connection.

Model 802's and the meters' signs are not in the model definitions; the
module reads a meter's W as positive while the home draws and model 802's
W as positive while the battery discharges, as evcc reads them; a device
that counts the other way shows its power turned.

## Fronius

Solar API v1, plain HTTP on port 80 unless given, no password (a GEN24
answers once it is turned on in the inverter's own web page). Fronius
publishes its specification only as a PDF; the fields, units and signs
here are those of the recorded answers open-source integrations' and pyfronius's
tests publish.

| Request | When | Read | Goes to |
|---|---|---|---|
| `GET /solar_api/v1/GetPowerFlowRealtimeData.fcgi` | every read | `Site`: `P_Grid` (W, positive while the home draws), `P_PV` (W, the panels', positive while producing), `P_Akku` (W, positive while the battery discharges), `Meter_Location`; each inverter's `P`, `SOC`, `Battery_Mode` | the grid meter's power (with `Meter_Location` `grid`); one inverter's power from `P_PV`, turned (of several, the one with the battery from `P` less `P_Akku`, the others from their `P`); the battery's power, turned, its `level` from its inverter's `SOC`, its `mode` `Battery_Mode` |
| `GET /solar_api/v1/GetInverterRealtimeData.cgi?Scope=Device&DeviceId=<n>&DataCollection=CommonInverterData` | every read, each inverter | `TOTAL_ENERGY` (Wh); `UDC`, `IDC`, `UDC_2`, `IDC_2`… | `exported` of an inverter without a battery, the hybrid's `ac` reading (none while it reads 0, as a GEN24 does while it updates); the strings `pv1`, `pv2`…, voltage times current |
| `GET /solar_api/v1/GetMeterRealtimeData.cgi?Scope=System` | with the totals | the meter with `Meter_Location_Current` 0 (the feed-in point): `EnergyReal_WAC_Sum_Consumed`, `EnergyReal_WAC_Sum_Produced` (Wh), `Details` | the grid meter's `imported`, `exported`; maker, model and serial of a meter device of its own |
| `GET /solar_api/v1/GetStorageRealtimeData.cgi?Scope=System` | with the totals | `Controller`: `StateOfCharge_Relative`, `Capacity_Maximum` (read as Wh), `Details` | the battery's `level` where its inverter gives none, `capacity`; maker, model and serial of a battery device of its own |
| `GET /solar_api/v1/GetInverterInfo.cgi` | with the totals | each inverter's `UniqueID` | its serial |

The meter at the feed-in point is a grid meter (`grid_meter`). A battery
is there while the power flow gives its power or an inverter a
`Battery_Mode` other than `disabled`. The inverter it is behind is the one
whose `Battery_Mode` is anything but `disabled`; failing that, the one
inverter that gives no `Battery_Mode`, or among those the one that gives
a `SOC`. That inverter (a Symo GEN24, a Symo Hybrid) is a hybrid: one
device with its panels (`solar`), the battery (`battery`) and the meter
(`grid`) as its parts, and its `TOTAL_ENERGY`, which counts the battery's
discharge too, the `ac` reading. An inverter read as a hybrid once stays
one, also after a restart: while it sleeps (a power flow with the site
and no inverter) or no inverter names the battery, the meter is still its
`grid` and the battery its `battery`, a part with no readings in that
read. A meter and a battery are devices of their own only for a Fronius
never read with a hybrid. One inverter's power is the panels'
(`P_PV`), so its battery is counted once, at the battery; at night, when
`P_PV` is null, it is 0. Of several inverters, the one the battery is
behind gives its `P` less `P_Akku`, as its AC output carries the
battery's charge and discharge; the others give their `P` and their
totals, each a device of its own. Without a battery the meter is a device
of its own. When the battery's inverter cannot be told, there is no
hybrid: the meter and the battery are devices of their own, every
inverter gives its `P` and none a total, and the battery's power is then
counted twice: at the battery and inside one inverter's power. An answer
whose `Head.Status.Code`
is not 0 (a Datamanager without storage answers 255), or whose
`Body.Data` is empty, has nothing of its kind. Without a meter
(`Meter_Location` not `grid`) there is no grid meter. A meter on the
consumption path (location 1), a generator's or a sub-load's is not read.
A battery has no totals in this API: its power and charge alone.

## Tesla Powerwall

A Powerwall 2 or Powerwall+ through its Backup Gateway, HTTPS on port 443
unless given. Tesla documents none of this; the paths, fields, units and
signs here are those the community's recorded answers show (the
powerwall2 notes on GitHub, the tesla_powerwall and pypowerwall
libraries).

- **Sign-in:** `POST /api/login/Basic` with `username` `customer`, the
  password typed in the set-up, an empty `email` and `force_sm_off`
  false. Its `token` goes with every request as `Authorization: Bearer`,
  and the cookies `AuthCookie` and `UserRecord` it sets go back as they
  were set. A refused password (HTTP 401) is said so at once, and the
  Powerwall is tried again only after 30 minutes, as asking again with it
  only locks the sign-in; adding the Powerwall once more with "Add a solar
  inverter or battery" sets its password again, its gateway known by the
  certificate it was added with. Too many sign-ins (429) are said so at
  once too, as a lock-out, and the Powerwall is tried again after 5
  minutes, or after the gateway's own wait (`Retry-After`) where it is
  longer. A request refused later (401, 403) signs in again
  once. Newer firmware may refuse the default password: the customer
  password is then set in the gateway's own page.
- **The certificate** is the gateway's own: the one shown when it is
  added is kept, by its SHA-256, and every later connection must show the
  same; a gateway that shows another is not trusted, and its devices are
  offline with the health saying so ("… shows another certificate than
  when it was added …: if its gateway was replaced or reset, remove it
  here and add it again").

| Request | When | Read | Goes to |
|---|---|---|---|
| `GET /api/meters/aggregates` | every read | `site`, `solar`, `battery`: `instant_power` (W), `energy_imported`, `energy_exported` (Wh) | the part `grid` (`grid_meter`, the gateway's meter at the grid point): power as given (positive while the home draws), `imported`, `exported`; `solar` (`solar_inverter`): power turned (positive while it produces), `exported` its yield and `imported` its own draw; `battery` (`home_battery`): power turned (positive while it discharges), `imported` its charge, `exported` its discharge |
| `GET /api/system_status/soe` | every read | `percentage` | `level` as Tesla's app shows it: (p − 5) / 0.95, as the gateway's figure counts the 5 % Tesla keeps back |
| `GET /api/operation` | with the totals | `real_mode`; `backup_reserve_percent` on the same scale | `mode` (`self_consumption`, `backup`, `autonomous`…); `reserve`, as the app shows it |
| `GET /api/system_status` | with the totals | `nominal_full_pack_energy` (Wh) | `capacity`, the 95 % of it the app's charge counts |
| `GET /api/status` | with the totals, without the sign-in | `din`, `version`, `device_type` (`teg` Backup Gateway 2) | the device's serial, the version, the gateway's model |

A Powerwall is one device, its site, solar and battery parts of it. The
solar is a part only once it produced (its `energy_exported` above 0 or a
power); without it the device is a `home_battery`. `load` is the
gateway's own sum, not taken. A Powerwall 3 has no such API on the home
network and is not read.

## Huawei SUN2000

Modbus TCP, holding registers, 32-bit values with the high word first,
at most 64 registers a request:

- **Through its SDongle** on the home network: port 502, unit id 1; read
  every 10 seconds, as the dongle answers slowly.
- **The inverter's own network:** its Wi-Fi access point SUN2000-…
  (192.168.200.1) or its LAN port: port 6607 (since its firmware of
  December 2021; 502 before), unit id 0.

Modbus TCP must be turned on in the inverter, with the installer's account
in the FusionSolar app (or the SUN2000 app on its own network): Settings ›
Communication configuration › Dongle parameter settings › Modbus TCP,
enabled without restriction. The module waits a second after the
connection opens and 50 ms between requests; one connection at a time, as
Huawei's inverters take one. Huawei publishes its interface only as a
PDF; the registers, gains and signs here are those of the open-source
huawei-solar library (github.com/wlcrs/huawei-solar-lib, `registers.py`).

| Register | Type, gain | Goes to |
|---|---|---|
| 30000 (15), 30015 (10) | text | the inverter's model and serial |
| 30071 | U16 | how many strings |
| 32016 + 2k, 32017 + 2k | I16 /10 V, I16 /100 A | the strings `pv1`, `pv2`…, voltage times current |
| 32064 | I32 W, the panels' DC input power | with a battery: the hybrid's `solar` power, turned |
| 32080 | I32 W, the AC output, a battery's discharge in it | without a battery: the inverter's power, turned |
| 32106 | U32 /100 kWh, the AC output's yield | with the totals: without a battery `exported`, with one the hybrid's `ac` reading |
| 32108 | U32 /100 kWh, the panels' DC input energy | with a battery, with the totals: the hybrid's `solar` `exported` |
| 37100 | U16, 1 normal | a grid meter (`grid_meter`; a hybrid's `grid`) only while normal |
| 37113 | I32 W, positive while feeding the grid | the grid meter's power, turned |
| 37119, 37121 | I32 /100 kWh | `exported` (its absolute value, as some meters send it below zero), `imported` |
| 37758 | U32 Wh | a battery only with a rated capacity; `capacity` |
| 37760 | U16 /10 % | `level` |
| 37762 | U16, 3 a fault | `state` `fault` |
| 37765 | I32 W, positive while charging | the battery's power |
| 37780, 37782 | U32 /100 kWh | `imported` (charged), `exported` (discharged) |
| 47086 | U16 | with the totals: `mode` (0 Adaptive, 1 Fixed charge/discharge, 2 Maximise self-consumption, 3 Time of use (LG), 4 Fully fed to grid, 5 Time of use (LUNA2000)) |
| 47102 | U16 /10 % | with the totals: `reserve` |

With a battery (a rated capacity at 37758) the inverter is a hybrid: one
device with its panels' DC side (`solar`), its battery and its power
meter (`grid`) as its parts, since its AC output carries the battery's
discharge, which is counted at the battery; its AC yield is the `ac`
reading. Without one it is its AC side, and its power meter a device of
its own. The batteries behind one inverter are one battery, as Huawei
counts them. An answer
"busy" or "failed" (exceptions 4 to 6) is asked again in place after 1 s,
2 s and 4 s, then counts as a missed read; it never takes the meter or
the battery away. A register the inverter does not have (exceptions 1 to
3) is "not this device"; no answer behind the dongle (11) is so at the
set-up and a missed read for an inverter read before, also right after
the module starts.
"Not available" (0xFFFF, 0x7FFF, 0xFFFFFFFF, 0x7FFFFFFF) is left out. The
meter and the battery are asked again with the totals while they did not
answer.

## Sungrow

Hybrid inverters of the SH series over Modbus TCP, port 502, unit id 1:

- **Through its WiNet-S dongle:** its Modbus TCP port turned on in the
  iSolarCloud app (Settings › Common settings › Modbus TCP 502 port), with
  a recent dongle firmware; the module waits 3 s after the connection
  opens and 50 ms between requests.
- **The inverter's LAN port:** a second after the connection opens, 10 ms
  between requests.

Input registers, numbered from 1 in Sungrow's documents and so asked one
lower (register 5017 is address 5016); 32-bit values come with their low
word first. Sungrow publishes its protocol only as a PDF; the registers,
scales and signs here are those of the open-source projects that read
them (mkaiser's Sungrow SHx Modbus integration, SunGather,
evcc's `sungrow-hybrid` template). Register numbers are the documents':

| Register | Type, scale | Goes to |
|---|---|---|
| 4990 (10), 5000 | text, U16 | the serial number; the model from the device type code (0x0E03 SH10RT, 0x0D09 SH5K-20, else "SH (device type 0x…)") |
| 5017 | 32 bits W, total DC power, read signed as it is sent | the inverter's power (a hybrid's `solar`), turned; below 0 is 0 |
| 13003 | U32 0.1 kWh, total PV generation | `exported` |
| 13001 | U16 bits: 0x2 charging, 0x4 discharging | the battery's direction |
| 13010 | S32 W, export power, positive while returning | the grid meter's power (`grid_meter`; a hybrid's `grid`), turned |
| 13022 | 16 bits W, battery power | its size; its direction from 13001's bits (unsigned on firmware before October 2024) |
| 13023 | U16 0.1 % | `level` |
| 13027, 13041 | U32 0.1 kWh | with the totals: the battery's `exported` (discharged), `imported` (charged) |
| 13037, 13046 | U32 0.1 kWh | with the totals: the grid meter's `imported`, `exported` |
| 5639 | U16 0.01 kWh | with the totals: `capacity` |
| holding 13050 | U16 | with the totals: `mode` (0 Self-consumption, 2 Forced mode, 3 External EMS, 4 VPP) |
| holding 13100 | U16 % | with the totals: `reserve` |

A battery is there with a capacity, a charge above 0 or one of the
battery's bits, and stays once found (also empty, idle and with no
capacity given, and after a restart); the inverter is then a hybrid, one device with its panels
(`solar`), its battery and its meter (`grid`) as its parts, and without
one the inverter and its meter are devices of their own. Its AC output's
total is not read. An answer "busy" or "failed" (exceptions 4 to 6) is asked
again in place after 1 s, 2 s and 4 s, then counts as a missed read; a
register the inverter does not have (1 to 3) is "not this device", and no
answer behind the dongle (11) is so at the set-up and a missed read for
an inverter read before, also right after the module starts. Its strings (MPPTs) are not read. "Not available" (0xFFFF,
0x7FFF, 0xFFFFFFFF, 0x7FFFFFFF) is left out.

## What is sent, and when

- **Every read** (power every 5 seconds, Huawei's dongle every 10): each
  power, a battery's charge and each string's power.
- **As they change:** a battery's state, capacity, reserve and mode.
- **Totals**, a hybrid's AC output with them, are read every 60 seconds
  and sent as they change and with
  the first read of each clock hour, so that the core's statistics hear
  them in every hour the source is read and never take an hour for a gap;
  the hours are the core's hours of a total, a reading on the hour closing
  the hour before.
- **After a source could not be read**, everything goes out again with
  its next read, its totals first.
- **Times:** this machine's, when the answer came.

## Its files

In the data folder, each written whole through a temporary file of mode
0600 from its first byte, then renamed:

- `sources.json`, format 3, with no secret in it: each source's id,
  maker, way in, address and port, Modbus unit id, what each of its things
  gave so far (its kind, maker, model, serial, version, its parts with
  each one's kind and values, its AC output, its strings), so that it is
  described the same while it cannot be read, the devices removed from it
  and those its hybrid took in. A file of another format is not read.
  `backup` copies it. A file that cannot be read leaves the module without
  sources, its health `degraded` with the reason, and the file untouched.
- `private/powerwalls.json`, format 1, in the folder `private/` (mode
  0700), which no backup holds: each Powerwall's customer password and its
  certificate's SHA-256, by its source's id. A module restored from a
  backup has none: its Powerwalls are not read and are offline, health
  asking for each one's password ("… has no password kept here, as a
  backup holds none: it is read again once it is added once more …"), and
  adding the Powerwall once more with its password reads it again, keeping
  the certificate it shows then. A file that cannot be read is not used
  and never written over; health names it.

A device removed is kept as removed and not described again; the source
goes once none of its devices is left.

## Privacy

- A Powerwall's password is kept only in `private/powerwalls.json`, in no
  backup, readable by the module's user alone, and never logged; it
  crosses the home network inside TLS to the gateway whose certificate was
  kept.
- Modbus TCP and Fronius's Solar API are not encrypted on the home
  network, as these devices speak them; neither carries a password.
- The readings say when a home makes and uses its power; they go to the
  core alone. Nothing is read from a maker's cloud.

## Health

`ok`, or `degraded` naming each source that cannot be read and why ("The
Huawei inverter at 192.168.1.80:502, unit 1: nothing answers at …",
"… did not answer within 15 s", "… refused the password", "… shows another
certificate …"), and each device a hybrid took in ("… the device
solar_…_meter is a part of its hybrid inverter solar_…_inverter: it can
be removed, and its role moved to the hybrid's part with POST
/energy/roles/replace …"). A source is `unknown` from the module's start until it
is read or found that it cannot be; `offline`, its values unavailable,
when it misses three reads in a row or answers nothing for 60 seconds. A
missed read is no answer, a connection refused or broken, a time-out, a
Modbus "failed" or "busy" past its retries, a gateway's 10 or 11 (for
Huawei and Sungrow once the source was read), an HTTP status of 500 or
more and an empty answer. Said at once, with no three reads waited for, is
exactly this: a refused password, a lock-out by too many sign-ins (and a
Powerwall with no password kept here), another certificate, and an answer
that is not that maker's device's (another HTTP status than 200 or a
server error, an answer that is not the maker's JSON, no SunSpec map, a
register a Huawei or Sungrow inverter says it does not have, 1 to 3).
It is then tried again after 5 seconds, 30, and then every minute,
counted from the first time it was said so (a refused password after 30
minutes); `online` with its next read. A device's answer that it has no such
register, or that it is busy, leaves the connection the address's
sources share open.

## Options

| Option | Default | What it does |
|---|---|---|
| `--every-ms` | the maker's (5,000; Huawei's dongle 10,000) | how often power is read |
| `--totals-ms` | 60,000 | how often totals are read |
| `--stale-ms` | 60,000 | a source with no answer for this long is offline |
| `--retry-ms` | 5,000 | the first pause before a source is tried again (then 6 and 12 times it) |
| `--settle-ms` | the maker's | the wait after a Modbus connection opens |
| `--refused-ms` | 1,800,000 | how long a source that refused its password waits before it is tried again |

## Limits

| Limit | Value |
|---|---|
| Sources | 16 |
| Models of a SunSpec map; registers of a model read | 64; 400 |
| Strings of an inverter | 16 (Fronius 8, Huawei 24 read, 16 described) |
| Inverters of a Fronius | 8 |
| A Modbus request | 125 registers (Huawei's 64); 5 s to answer (Huawei 10 s, its dongle 15 s; Sungrow's WiNet-S 10 s) |
| An answer over HTTP; one request | 256 KiB; 10 s |
| A connection to open | 3 s |
| A maker's or model's name kept | 60 characters |
| An address; a password | 260; 128 characters |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| Messages from the tasks and the conversations, queued | 64 |
| A health detail | 1,000 characters |
| Memory | the module's cap, 32 MiB |

## How it is verified

| What | On what |
|---|---|
| Modbus TCP's frames, an exception, a wrong length; values in both word orders, signed and unsigned, a float, text, scale factors | unit tests (`modbus.rs`) |
| The layout: a meter at the grid point a `grid_meter`, a SunSpec meter a `power_meter`; a hybrid one device with its `solar`, `battery` and `grid` parts of their kinds and its AC output a reading, never an energy meter; an inverter turned hybrid described by its parts; strings readings of their power, never a power measurement, in whole watts above zero while they produce; a Powerwall one device, a `home_battery` without solar | unit tests (`device.rs`, `fronius.rs`, `huawei.rs`, `sungrow.rs`, `tesla.rs`, `setup.rs`) and `tests/e2e.rs` |
| SunSpec: the common model; an inverter by day with scale factors and at night, a total that wrapped, values and a scale factor not implemented, a float inverter; strings from the MPPT model; a grid meter returning by day and drawing at night, a float meter; a battery charging by day and discharging at night, a fault, model 124 filling what 802 lacks, the capacity as the nameplate's share between SoCMin and SoCMax and none without both; a hybrid's four modules (AC = PV − charge + discharge): its storage modules by name and, unnamed beside a storage model, by place, strings named PV1 to PV4 or MPPT 1 to 4 staying strings, the inverter's side as the battery's power is known (the PV modules' DC side; the AC power less 802's W; the AC power alone), a PV module without its energy giving no total | unit tests (`sunspec.rs`), register images written from the SunSpec Alliance's model definitions, since no recorded register dump is published with them |
| Fronius: a Symo GEN24 with its BYD battery and Smart Meter as recorded (power, totals, strings from voltage and current, capacity, mode, serials; the hybrid's inverter with no total); a day built from it (producing, charging, returning: signs turned); a Symo at night as recorded and a night built with the battery discharging; a GEN24 and a Symo, the GEN24's battery discharging (its AC power less the battery's, no total; the Symo's own); the battery's inverter without a `Battery_Mode` (the one inverter, the one with a `SOC`, none told and so no total); a GEN24 without a battery, a Datamanager without storage (code 255), a total of 0 while updating, an answer that is not Fronius's, no meter | unit tests (`fronius.rs`), the answers open-source integrations' tests recorded (`tests/fixtures/fronius/`), trimmed |
| Tesla: a day as the community's capture of firmware 21.44 recorded it (its serial numbers replaced): the meters' signs and totals, the charge and reserve on the app's scale, the capacity, the gateway; returning by day and discharging at night built from it, the scale's ends, no solar without panels, an answer that is not a Powerwall's, a total missing | unit tests (`tesla.rs`), `tests/fixtures/tesla/` |
| Huawei: a hybrid (one device with its four streams: its panels' DC side, 32064 and 32108, though 32106 is more; its battery; its power meter; 32106 its AC output's reading) and an inverter without a battery (its AC side, 32080 and 32106, its meter a device of its own) with signs turned and gains applied, and a night; values not available, a fault, the mode and reserve, no battery without a rated capacity, a meter not normal | unit tests (`huawei.rs`), register images written from huawei-solar-lib's register table |
| Sungrow: a day read from one-based registers, low word first, with and without the totals' read, the hybrid one device with its panels, battery and meter; 5017 read signed (below 0 is 0, "not available" none); a night, the battery's direction from the state's bits with a signed and an unsigned power, a total not available, no battery (the inverter and its meter each a device), the models and modes | unit tests (`sungrow.rs`), register images written from the projects' register tables |
| A thing's description from what it gave, strings as parts, the readings' rhythm (power each read, the state as it changes, totals with their read and each clock hour, all again after a silence); a battery's state from its power; the store written and read with its password kept private and out of `Debug`; ports, unit ids and pauses by maker; the back-off counted from the first report (5 s, 30 s, a minute), a refused password's 30 minutes and a lock-out's 5 minutes or the gateway's own wait; a read refused past the last register; the set-up's words | unit tests (`device.rs`, `model.rs`, `store.rs`, `source.rs`, `modbus.rs`, `setup.rs`) |
| The whole module as the core sees it. A fake Modbus device with a SunSpec map: an address where nothing answers and a unit without a map asked again with why; added, described (the hybrid one device with its `solar`, `battery` and `ac` parts and its strings, the meter a `power_meter` of its own), read by day and night in HomeSM's signs (the hybrid's panels from its PV modules, its AC output a reading, its battery's usable capacity); a second unit behind the same address; a unit whose map has no end mark; the first again said to be here; the device stops answering (offline, `degraded`) and comes back; devices removed, the source going with its last; kept over a restart. A fake Fronius answering the recorded answers: another web server refused, added and read (the GEN24 one device with its battery and its meter as its `grid`, its `TOTAL_ENERGY` the `ac` reading, no total of its panels), the night, it stops answering. A fake Powerwall gateway over TLS with a certificate of its own: a Powerwall 3 said to have no local API, a form without its password, a refused password, signed in and read (one device with its site as `grid`, its solar and its battery; the app's scale, the mode, the capacity), its password and certificate kept in `private/` (the folder 0700, the file 0600) and in neither `sources.json` nor a backup; its password changed in the gateway refused at once with how to set it again, then set again by adding it once more, the certificate kept; restored without `private/`, not signed in, health asking for its password, read again once added once more; then another certificate refused and said so. A fake Huawei through its dongle: no inverter behind it (11) at the set-up bringing the form back, its ways' defaults, added and read as one hybrid device with its four streams; its meter's and battery's blocks each answered "busy" once, both still read over the same connection with nothing offline; busy past the retries a missed read, the connection kept; after a restart, two 11s two missed reads, not offline. A fake Sungrow at its LAN port, added and read as one hybrid device, its capacity register answered "busy" once with nothing offline, by night | `tests/e2e.rs`, on local ports |

It has not run against a real inverter, meter, battery or gateway: none
was at hand. Not verified, since no recorded answer of the maker's shows
them: a SunSpec meter's and model 802's signs on real devices, model 1's
length on older devices, and makers' maps beyond the model definitions;
Fronius's `P_Akku` sign (open-source integrations and evcc read it so, no
recorded answer shows a battery charging), `Capacity_Maximum` in Wh, a
meter at the feed-in point returning, and GEN24 firmware newer than the
recorded answers; a Powerwall's answer to a wrong password on current
firmware, how long its sign-in lasts, its certificate after a firmware
update, the app's scale for the charge and reserve, the usable capacity as
95 % of `nominal_full_pack_energy`; every Huawei and Sungrow register, gain
and sign above (taken from the open-source projects, not from the makers'
documents), Huawei's dongle timing, 32108 as the panels' DC input energy, Sungrow's battery power on
current firmware and its capacity register on older firmware.

## What it does not cover

- Control: charging or discharging a battery, its mode or reserve set,
  an inverter's power limited.
- SunSpec's other models (DER models 701 and on, string combiners,
  trackers), several meters or batteries in one map (the first is read),
  and Modbus RTU.
- Fronius's meters off the feed-in point (consumption path, generators,
  sub-loads), its Ohmpilot, its archive data, and Fronius's Modbus (read
  through SunSpec).
- A Powerwall 3, a Powerwall 1, Tesla's cloud (Fleet API), the gateway's
  grid status and its several batteries apart.
- Huawei's optimisers, each battery apart, the SDongle's own registers
  (unit 100) and the EMMA; Sungrow's strings and AC output, the older
  Wi-Fi dongle and Sungrow's encrypted protocol; other inverters of either
  maker.
- A home use meter: no source's figure for the home's use is measured.
