# The Bluetooth module

The module `bluetooth` reads Bluetooth LE sensors and beacons that only
broadcast: thermometers, door, motion and leak sensors, buttons, and tags
that tell whether someone or something is near. It hears their
advertisements through BlueZ, the Linux Bluetooth service, on the D-Bus
system bus, and through ESPHome's Bluetooth proxies on the network, an
SMHUB's own among them when HomeSM runs on one; it never connects to a
device. It is a role of the
HomeSM executable (`homesm module bluetooth`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup` and
`remove`, and three set-up flows: `add` ("Add a Bluetooth device"), `key`
("Change a device's key") and `proxy` ("Bluetooth proxies").

A device is added the same way whichever radio hears it, and it is one
device when BlueZ and several proxies hear it: its readings are the latest
any of them heard, its signal the strongest
([architecture.md, A30](../architecture.md#bluetooth-heard-through-esphome-proxies)).
The formats are read by one library, `homesm-ble`, which knows nothing of
radios.

The core offers the module on every machine, since a machine without a
Bluetooth adapter of its own still hears through proxies. Like every
module it is off until someone turns it on: choosing Bluetooth under "Add a
device" does it for an administrator.

| Family | Recognised by | Kind | Capabilities |
|---|---|---|---|
| BTHome, versions 1 and 2 (bthome.io), plain and encrypted | service data 0xFCD2 (version 2), 0x181C and 0x181E (version 1) | `gas_meter` or `water_meter` when all it counts is gas or water, no energy among it; otherwise none: the person says what it is | what the device sends, below |
| Xiaomi MiBeacon, versions 2 to 5, encrypted from version 4 | service data 0xFE95 | from the model: thermometers `climate_sensor`, door sensors `contact_sensor`, motion sensors `motion_sensor`, flood sensors `leak_sensor`; plant sensors none | `temperature_measurement`, `humidity_measurement`, `illuminance_measurement`, `contact`, `occupancy`, `water_leak`, `smoke`, `battery` |
| iBeacon tags | manufacturer data of Apple (0x004C) beginning 0x02 0x15 | `tag` | `presence` (present, distance) |
| Govee thermometers | manufacturer data 0xEC88, 0x8801, or 0x0001 with a Govee name (`GVH5075_…`, `Govee_H5074_…`, `GV5179_…`) | `climate_sensor` | `temperature_measurement`, `humidity_measurement`, `battery` |
| Ruuvi tags, data formats 3 and 5 | manufacturer data of Ruuvi (0x0499) | `climate_sensor` | `temperature_measurement`, `humidity_measurement`, `pressure_measurement`, `battery` (voltage) |
| SwitchBot sensors: Meter, Meter Plus, Indoor/Outdoor Thermo-Hygrometer, Meter Pro, Meter Pro CO2, Contact Sensor, Motion Sensor | service data 0xFD3D (0x0D00 on older firmware) by its device type byte; a thermometer's manufacturer data of SwitchBot (0x0969) | from the model: thermometers `climate_sensor`, the Contact Sensor `contact_sensor`, the Motion Sensor `motion_sensor` | `temperature_measurement`, `humidity_measurement`, `co2_measurement`, `contact`, `occupancy`, `battery` |

SwitchBot's Bot, Curtain and Lock are heard and named in the list of a
set-up conversation, and not added: they are moved over a connection,
which the module does not make ([below](#switchbots-bot-curtain-and-lock-the-connection)).

Every device also has `signal` (its strength in dBm: the strongest of the
radios that heard it in the last 30 s).

## How it hears devices

Through two kinds of radio, side by side: the machine's own adapter
through BlueZ, and ESPHome's Bluetooth proxies over the network.

### Through BlueZ

- **Through BlueZ, never the radio itself.** BlueZ owns the adapter; the
  module is one of its clients on the system bus and needs no rights to
  the radio. It reads BlueZ's device objects and their changes
  (`InterfacesAdded`, `PropertiesChanged`, `InterfacesRemoved`) and the
  data in them (`ManufacturerData`, `ServiceData`, `Name`, `RSSI`). It
  uses the first adapter BlueZ has (`hci0` before `hci1`). Nothing is
  polled.
- **Passive scanning, where BlueZ offers it.** When the adapter has
  BlueZ's advertisement monitor (`org.bluez.AdvertisementMonitorManager1`),
  the module registers one monitor with "or" patterns that match the data
  of the six families above. BlueZ then scans passively and makes device
  objects only for advertisements that match. The monitor also tells when
  a device is in range and when it has not been heard for 120 s (any
  signal counts; every advertisement is passed on).
- **Otherwise discovery with a filter.** Where BlueZ has no advertisement
  monitor, or does not accept or activate the module's within 5 s, the
  module starts discovery for Bluetooth LE only, with every advertisement
  reported (`Transport` `le`, `DuplicateData` true). BlueZ then makes device
  objects for everything it hears, phones included, and the module drops
  what it does not read.
- **What it costs the radio.** Scanning passively, the radio only
  listens: it sends nothing. Scanning actively, it also sends a scan
  request to every device that accepts one and listens for the answer;
  that takes air time, and on a radio that shares its antenna and time
  with Wi-Fi (such as the AIC8800 in an SMHUB) time from Wi-Fi as well.
  BlueZ's discovery also listens a larger share of the time than its
  passive scan. The intervals are BlueZ's and the kernel's settings
  (`[LE]` in `/etc/bluetooth/main.conf`); the module does not change them.
  BlueZ ends the module's discovery and removes its monitor when the
  module stops.
- **Active scanning only when it is needed.** With the monitor, the module
  also scans actively while a set-up conversation listens (to hear
  devices that answer only then, and their names), and for as long as a
  Govee H5072, H5075, H5129, H5074 or H5179, or a SwitchBot Contact
  Sensor or Motion Sensor, is added: those send their readings only in
  answer to a scan request. A SwitchBot thermometer sends its readings in
  every advertisement and its battery only in the answer, so without an
  active scan it has no battery level.
- **Only what changed arrives.** BlueZ passes on an advertisement when its
  data changed, or every advertisement in discovery. Most of these formats
  carry a counter, so each new report is new data; a device that keeps
  sending the same values is heard again when its values change.

### Through ESPHome Bluetooth proxies

An ESPHome device with `bluetooth_proxy:` in its configuration (an ESP32
placed somewhere in the house) passes on the advertisements it hears to a
client of its native API. So does an SMHUB's own proxy, `smhub-broker`:
on an SMHUB whose `/opt/firmware/bluetooth_proxy_mode` is `hci` it holds
the SMHUB's radio itself, BlueZ is not started, and the proxy is the only
way to hear Bluetooth there.

- **One session per proxy, its own.** The module keeps a session of
  ESPHome's native API open with each proxy, plain or encrypted with the
  proxy's key, in the same way as the [ESPHome module](esphome.md) (the
  same connection code, `homesm-esphome`). Beside it, the ESPHome module
  may have a session of its own with the same device for its entities;
  ESPHome serves several clients.
- **An SMHUB's own, without being asked.** When HomeSM runs on an SMHUB
  whose proxy holds the radio, the module listens through `127.0.0.1:6053`
  with the key every SMHUB ships with (published with its configuration, as
  the [hub module](hub.md) uses it); an SMHUB whose key was changed on its
  ESPHome page gets that key in "Bluetooth proxies". With the mode `bluez`
  or `dbus` the proxy goes through BlueZ, and the module hears through
  BlueZ itself.
- **What the proxy can.** The module reads `bluetooth_proxy_feature_flags`
  from the proxy's `DeviceInfoResponse`. A device without a proxy (neither
  the flag for passive scanning nor the older proxy version) is reported
  as "not a Bluetooth proxy" and tried again later.
- **Raw advertisements where offered.** With the flag for raw
  advertisements the module subscribes to them
  (`SubscribeBluetoothLEAdvertisementsRequest` with the raw flag): each
  message carries a batch of advertisements (an SMHUB's proxy at most 16;
  the module reads at most 64 from one), each the address, the signal
  strength and the AD structures as they were on the air, up to 62 bytes.
  The module reads the names, the 16-bit service data and the manufacturer
  data from them itself. A proxy without raw advertisements sends each
  advertisement taken apart (`BluetoothLEAdvertisementResponse`: service
  data by UUID as text, manufacturer data by company id), which is read
  the same way.
- **A look at each, and nothing more for the rest.** A proxy passes on
  everything it hears, phones included. Each advertisement is checked for
  the service data or the manufacturer id of one of the six families
  (BTHome's 0xFCD2, 0x181C, 0x181E; Xiaomi's 0xFE95; Apple's 0x004C beginning
  0x02 0x15; Ruuvi's 0x0499; Govee's 0xEC88, 0x8801, 0x0001; SwitchBot's
  0xFD3D, 0x0D00 and 0x0969), and only
  those go on to be read; while a set-up conversation is open, so do
  advertisements that carry only a name (a scan response), so that a
  device can be listed by its name.
- **Scanning actively only when needed, and only where the proxy says how
  it scans.** A proxy with the flag for its scanner's state and mode
  reports whether it scans actively or passively, and by its own
  configuration. While the module wants active scanning (a set-up
  conversation listens, a Govee that needs it is added) it asks such a
  proxy to scan actively, and gives it its configured mode back
  afterwards. A proxy that does not report its mode is left as it is:
  ESPHome scans actively unless its configuration says `active: false`.
  An SMHUB's own proxy is never asked: on an SMHUB (`smhub-broker`
  1.0.5-1~dev3) a request to scan actively made its radio reset over and
  over until the session ended. Active connections to devices are
  never asked for.
- **A proxy that goes away** is seen when its connection closes, or when a
  ping sent after 60 s of silence gets no answer within 15 s. The module
  connects again after 1, 2, 5, 10, 30 and then every 60 seconds. When the
  module stops, each proxy gets its configured mode back, the subscription
  ends (`UnsubscribeBluetoothLEAdvertisementsRequest`) and the session says
  goodbye.

### One device, several radios

- **Readings:** the latest from whichever radio. A report two radios both
  hear is read once, by its counter where the format has one (BTHome's
  packet id, a MiBeacon's frame counter, a Ruuvi tag's measurement
  number), and otherwise sent again only when it changed or once a minute.
- **Signal:** the strongest of the radios that heard the device in the
  last 30 s; a tag's distance is worked out from it, so it is the distance
  to the nearest radio.
- **Online and present:** heard by any radio. A device that BlueZ's
  advertisement monitor has in range stays online and present until the
  monitor reports it lost and no proxy has heard it for the usual time; a
  device heard only through proxies (or BlueZ's discovery) is away 120 s
  (a tag) or offline 15 minutes (a sensor) after its last advertisement.

## Adding a device

"Add a Bluetooth device" is a conversation:

1. **Listening.** For 15 s the module keeps what it hears of the six
   families through every radio ("Bring the device close to the hub or to
   a Bluetooth proxy…"). A button press or a change in what it measures
   wakes devices that report rarely.
2. **Which device?** What was heard, the strongest signal first: its
   family and model ("Xiaomi LYWSD03MMC", "Govee H5075", "RuuviTag",
   "iBeacon tag (major 1, minor 258)", "BTHome device “ATC_8F80A5”"), its
   address, its strongest signal and the proxy that heard it so ("−60 dBm
   through hall-proxy"), and what it reports ("21.4 °C, 45 % humidity"), or
   why it cannot be read ("Encrypted: its key is needed."). "Listen again"
   listens once more. Devices already added are not listed.
3. **Its key,** for an encrypted device: 32 hexadecimal characters, the
   bind key of a Xiaomi device (it comes from Xiaomi's cloud, for example
   read from the Mi Home account by a tool made for it) or the encryption
   key set in a BTHome device's firmware. The key is checked at once
   against the advertisement that was heard; one that does not open it is
   refused ("The key does not fit") and can be entered again.
4. **Added.** The device appears among the devices, to be named and put
   in a room there.

"Change a device's key" lists the added BTHome and Xiaomi devices, with
the reason when what one sends cannot be read, and takes a new key. A
Xiaomi device gets a new bind key whenever it is paired again with its
maker's app. The new key is checked against the device's last
advertisement that needed one, when there was one since the module
started.

## Bluetooth proxies

"Bluetooth proxies" lists the proxies the module listens through, each
with its address and how it is doing ("listening: raw advertisements,
scanning passively", or why not), and offers:

- **Add a Bluetooth proxy.** One mDNS question for ESPHome devices
  (`_esphomelib._tcp.local`, 3 s, as the ESPHome module asks it), then a
  choice of what answered (name, address, "encrypted", "already added")
  and "Enter an address". The form asks for the address (an IP address or
  a host name, with `:port` when it is not 6053) and the proxy's API key
  (`api: encryption: key`, 44 characters of base64; empty for a proxy
  without encryption). The module connects within 4.5 s, so that the step
  is answered within the protocol's 5 s, and answers "Listening through
  Hall proxy", or an error in plain words: nothing answered, the key is
  needed, there is no encryption, the key was refused, it did not answer
  in time, it is not a Bluetooth proxy. From an error, any answer goes back
  to the form. A proxy is known by its MAC address (`px_` and 12
  hexadecimal digits): the same proxy at a new address replaces the old
  entry.
- **A proxy that was added:** change its address or key, or remove it.
  A removed proxy is given its configured mode back and unsubscribed.
- **An SMHUB's own proxy** (when HomeSM runs on an SMHUB whose proxy holds
  the radio): give the key shown on the SMHUB's ESPHome page (empty for the
  key it came with), stop listening through it (for an SMHUB whose
  Bluetooth another system uses alone), or listen through it again.

The devices themselves are then added with "Add a Bluetooth device", as
any other.

## What is kept, and what is forgotten

Only devices a person adds become devices. While a set-up conversation is
open, what is heard of the six families is kept in a list of at most 64
devices (the one heard longest ago goes when it is full), and the names
heard with at most 128 addresses, for a proxy's advertisements that come
without one; both are forgotten when the last conversation ends. Without
an open conversation, an advertisement of a device that was not added is
dropped as it arrives: nothing of it is kept or reported.

## The devices

| Field | Value |
|---|---|
| id | `bt_` and the address as 12 hexadecimal digits (`bt_a4c138565384`); an iBeacon tag `ib_` and 12 hexadecimal digits of the SHA-256 of its identity |
| identifiers | `mac`: the address; an iBeacon tag `vendor`: `ibeacon:<uuid>:<major>:<minor>` |
| maker, model | Xiaomi and its model (by its product id), Govee and the model of its name, Ruuvi and RuuviTag; `iBeacon tag`; `BTHome device` and its name |
| versions | the firmware a BTHome device announces (objects 0xF1, 0xF2) |
| kind | as in the table above |
| availability | `online` once heard by any radio; `offline` 15 minutes after the advertisement monitor reports it lost or BlueZ forgets it, or, heard through proxies or BlueZ's discovery, 15 minutes after its last advertisement. A device that reports only when something happens (a BTHome device that says so, Xiaomi door, motion and flood sensors) and a tag stay `online` |
| description | why its advertisements cannot be read, while they cannot |
| parts | `main` with its readings, `signal`, and for a tag `presence`; a second reading of the same kind (a BTHome device with two temperatures, the remote sensor of a Govee H5178) on `main_2` ("Sensor 2"); a BTHome device's gas meter on `gas` ("Gas", of the kind `gas_meter`) and its water meter on `water` ("Water", `water_meter`), a second on `gas_2`, `water_2` ("Gas 2", "Water 2"); each button on `button_1`, `button_2` … ("Button 1") |

An iBeacon tag is known by its UUID, major and minor, not by its address:
some tags change their address, and the tag is followed to the new one. A
device's parts grow when it sends a reading it had not sent before; that
is kept.

## Readings

All in the catalogue's units. A reading is sent when it changed, and a
reading that did not change at most once a minute. A report the device
repeats (the same counter: BTHome's packet id, the frame counter of a
MiBeacon, the measurement number of a Ruuvi tag) is read once.

| BTHome object | Capability, value |
|---|---|
| 0x01 battery, 0x15 battery low, 0x0C voltage (mV) | `battery` level, low, voltage |
| 0x02, 0x45, 0x57, 0x58 temperature | `temperature_measurement` temperature |
| 0x03, 0x2E humidity | `humidity_measurement` humidity |
| 0x04 pressure | `pressure_measurement` pressure |
| 0x05 illuminance | `illuminance_measurement` illuminance |
| 0x0B, 0x5C power; 0x4A voltage (0.1 V); 0x43, 0x5D current | `power_measurement` power, voltage, current |
| 0x0A, 0x4D energy (kWh, stored as Wh) | `energy_meter` imported |
| 0x4B (uint24), 0x4C (uint32) gas, in thousandths of a m³ (stored as litres) | `gas_meter` volume, on the part `gas` |
| 0x4F water, in thousandths of a litre (uint32) | `water_meter` volume, on the part `water` |
| 0x49 volume flow rate, in thousandths of a m³ an hour (uint16; stored as litres a minute) | `flow` of the gas or the water meter: the one meter its advertisement holds, else the one the device reported before; with both or neither, not read |
| 0x12 CO₂; 0x0D PM2.5; 0x0E PM10 | `co2_measurement`, `pm25_measurement`, `pm10_measurement` |
| 0x11 opening, 0x1A door, 0x1B garage door, 0x2D window | `contact` open |
| 0x20 moisture (wet) | `water_leak` leak |
| 0x21 motion, 0x23 occupancy | `occupancy` occupied |
| 0x29 smoke; 0x17 carbon monoxide | `smoke` detected; `carbon_monoxide` detected |
| 0x3A button: press, double, triple, long (and its long double and triple), hold, release | `button` events pressed, multi_pressed (count 2 or 3), long_pressed, released |

Objects are read in order with the lengths of BTHome's table, and reading
stops at an object id the table does not have, as the format says.
Version 1's objects are read by their own length and format byte.

| MiBeacon object | Capability, value |
|---|---|
| 0x1004, 0x4C01 temperature; 0x100D temperature and humidity | `temperature_measurement` temperature |
| 0x1006, 0x4C02, 0x4C08 humidity | `humidity_measurement` humidity |
| 0x100A, 0x4803, 0x4C03 battery | `battery` level |
| 0x1007 (plant and motion sensors), 0x4805 illuminance | `illuminance_measurement` illuminance |
| 0x1019, 0x4804 door | `contact` open |
| 0x0003, 0x000F, 0x4A08 motion (with a light level on some); 0x1017, 0x4818 "no motion for so long" ends it | `occupancy` occupied |
| 0x1014, 0x4806 moisture | `water_leak` leak |
| 0x1015 smoke | `smoke` detected |

Govee: temperature, humidity and battery in the layout its company id and
length give (three packed bytes for the H5072, H5075, H5101 and their
kind; hundredths for the H5074, H5051 and H5179); a reading with the
device's error flag set is left out. Ruuvi format 5: temperature,
humidity, pressure, battery voltage; format 3 the same with its own
scaling; a value the tag marks as not available is left out.

SwitchBot, as SwitchBot's own BLE document describes its advertisements
(OpenWonderLabs, "SwitchBotAPI-BLE"): the first byte of the service data is
the device type ('T', 'i', 'w', '4', '5' the thermometers, 'd' the Contact
Sensor, 's' the Motion Sensor; bit 7 on a Contact Sensor says it is
encrypted, which is not read), the third its battery in bits 6 to 0. A
thermometer's reading is three bytes, in the service data from its fourth
byte and in the manufacturer data from its ninth, after the device's
address: tenths of a degree in bits 3 to 0, then the whole degrees with
bit 7 set above zero, then the humidity in bits 6 to 0 (bit 7 there is the
unit its screen shows, not the unit of the value, which is always °C). The
Meter Pro CO2 adds its CO₂ in ppm, big-endian, at the manufacturer data's
fourteenth byte. The Contact Sensor: bit 6 of the second byte is motion
(it has a motion sensor of its own), bits 2 and 1 of the fourth byte the
door (closed, open, or open for longer than the person set, which is
open). The Motion Sensor: bit 6 of the second byte is motion. Each reading
is sent when it changes, as for the others; its light level (dark or
bright, not lux), the button and the in and out counters of the Contact
Sensor are not read.

**A tag's presence.** `presence` `present` is true while any radio hears
the tag. It becomes false once none does: when the advertisement monitor
reports the tag lost (120 s without a signal), 90 s after BlueZ forgets it
(BlueZ removes a device it has not heard for 30 s, its
`TemporaryTimeout`), and, heard through proxies or BlueZ's discovery,
120 s after its last advertisement there. `distance` is worked out from the
strongest signal and the strength the tag says it has at 1 m, as
in free space (10^((power at 1 m − signal) / 20) metres, 0.1 to 100 m):
walls and bodies make it a guess, good for "near" and "far" only. The
signal strength and the distance are sent at most every 30 s, or at once
when the strength moved by 10 dB.

## Encrypted devices

- **BTHome version 2:** AES-CCM with the device's 16-byte key and a 4-byte
  tag; the nonce is the address, the UUID 0xFCD2, the device information
  byte and the 4-byte counter. Version 1 (0x181E): the address, the UUID
  and the counter, with 0x11 as associated data.
- **MiBeacon versions 4 and 5:** AES-CCM with the bind key and a 4-byte
  tag; the nonce is the address written backwards, the product id, the
  frame counter and the 3-byte extension of the counter at the end, with
  0x11 as associated data. The older encryption of versions 2 and 3 is not
  read.
- **Replays are dropped.** An encrypted advertisement whose counter is
  below the last one read is dropped, unless the counter starts again
  below 256 after having passed it (the device restarted). The counter is
  kept in memory only: after the module restarts, the first advertisement
  is taken.

## SwitchBot's Bot, Curtain and Lock: the connection

SwitchBot's Bot (a finger that presses a switch), Curtain and Lock are
moved by commands written to them over a Bluetooth connection, as
SwitchBot's BLE document describes it: the service
`cba20d00-224d-11e6-9fb8-0002a5d5c51b`, a command of at most 20 bytes
(0x57, a header byte, its arguments) written to its characteristic
`cba20002-…`, the answer notified on `cba20003-…` (its first byte 0x01
done, 0x03 busy, 0x07 to 0x0A a password or encryption is needed). The
module only listens: it makes no connection to a device.

Designed, not built:

- **A connection for a command, and only then:** the module connects,
  writes the command, waits for the answer and disconnects. What the
  devices are doing between commands is read from their advertisements, as
  for every other device, so nothing is polled and no connection is kept.
- **Through the radio that hears the device best** and can connect: BlueZ
  (`org.bluez.Device1.Connect`), or an ESPHome proxy with active
  connections (`bluetooth_proxy: active: true`) that reports a free one;
  the next radio when that one cannot. An SMHUB's own proxy is not asked to
  connect, as it is not asked to scan actively: its radio resets under
  load (below, "What was heard on the hub").
- **One command at a time per device,** at most 4 waiting; `failed` when
  the connection is not made within 10 s or the answer does not come
  within 5 s. `confirmed` when the device answers 0x01 and its next
  advertisement shows the new state, `sent` when it says nothing of its
  state (a Bot that presses).
- **What they offer:** the Bot `onoff` in its switch mode and `push_button`
  in its press mode, the Curtain `window_covering` (SwitchBot counts 0 as
  open, the catalogue as closed), the Lock `lock`, and each its `battery`.
- **A password or a lock's key:** a Bot with a password and every Lock
  encrypt their commands. The key is given in the module's `key`
  conversation, as a Xiaomi bind key is; the module never signs in to
  SwitchBot.

A Bot, a Curtain or a Lock is listed in "Add a
Bluetooth device" as "Not readable: SwitchBot devices that are moved over
a connection are not read." and cannot be added.

## Commands

None: these devices only report. A command is refused with 1002 (1001 for
a device the module does not have).

## Its file

`bluetooth.json` in the module's data folder: format 1, and per device its
id, family, address or iBeacon identity, model, key, whether it reports
only when something happens, and what it was heard to report; the
proxies added, each with its id, address, key and node name; and, once
the person changed it, how an SMHUB's own proxy is used (turned off, its
key). It is written whole and renamed into place, readable by the module's
user only, because it holds the keys. A file that cannot be read is left
alone: the module reports `degraded`, adds nothing and listens through no
proxy until it is fixed or removed. A backup copies it.

## Health

`ok` while some radio hears and every proxy added is listened through,
with how: "Listening passively (BlueZ's advertisement monitor) on hci0,
and through the Bluetooth proxy hall-proxy; 3 devices.", "Listening
through the hub's own Bluetooth proxy; 2 devices." It reports one
network, `bluetooth` (type `bluetooth`, title "Bluetooth"), `running` while
some radio hears, with how in its detail, its devices, `backup`, and the
flows `add`, `proxy` and `key`. Its radios are this machine's adapter
("This machine's Bluetooth (hci0)", or `bluez` and why when BlueZ cannot
be used) and each proxy (an SMHUB's own as "The SMHUB's own Bluetooth
proxy", another by its node name), each with how it hears ("raw
advertisements, scanning passively") or why it does not. "Add a device ›
Bluetooth" reads them to say what listens; "Bluetooth proxies" is the
flow whose `purpose` is `network`, "Add a Bluetooth device" the one that
adds. `degraded` with
the reason in plain words when a proxy cannot be used ("The Bluetooth
proxy hall-proxy (192.168.1.40:6053): the device refused the encryption
key.") or nothing hears at all; BlueZ's own reason is given only then,
since on an SMHUB whose proxy holds the radio BlueZ does not run: the system
bus cannot be reached; BlueZ is not running; the system bus does not let
the user talk to BlueZ; BlueZ has no adapter; the adapter is off. The
module does not turn an adapter on. It waits for BlueZ to start, an
adapter to appear or to be turned on, and carries on by itself; a lost
connection to the system bus is tried again after 5 s, 30 s, then every
60 s.

## Rights

BlueZ's D-Bus policy decides who may use it. Debian, Ubuntu, Raspberry Pi
OS and others admit only members of the group `bluetooth`: there, add the
user (`usermod -a -G bluetooth homesm`). On an SMHUB the policy lets every
user call BlueZ, so the user `homesm` needs no group; the SMHUB package
adds it to `bluetooth` where that group exists. Without it the module
reports that the system bus does not let it talk to BlueZ.

On an SMHUB the hub's own software can hold the Bluetooth radio: its
Bluetooth proxy for ESPHome (`smhub-broker`) uses it directly when
`/opt/firmware/bluetooth_proxy_mode` is `hci`, and BlueZ is then not
started; the module then listens through that proxy. With the mode
`bluez` the proxy goes through BlueZ, and both share the radio.

A proxy is reached over TCP like any ESPHome device: the module needs the
network, and nothing of the proxy but its address and its key.

## Options

| Option | Meaning |
|---|---|
| `--fake-radio` (or `HOMESM_BLUETOOTH_FAKE=1`) | the simulated radio in place of BlueZ, below; proxies are listened through as ever |
| `--listen-seconds <n>` | how long a set-up conversation listens, 1 to 60 s (15 unless given; for tests) |
| `--hub-proxy <address:port>` | where an SMHUB's own proxy answers (for tests; on an SMHUB whose proxy holds the radio, `127.0.0.1:6053`) |

## Limits

| Limit | Value |
|---|---|
| Added devices | 128 |
| Devices heard while a conversation listens | 64; forgotten with the last conversation |
| Names kept while a conversation listens | 128 addresses; forgotten with the last conversation |
| Open set-up conversations | 4; one left alone for 30 minutes ends |
| Listening in set-up | 15 s |
| Notes from BlueZ and the proxies waiting for the module | 512 in all; when full, the newest are dropped and counted in the log |
| D-Bus signals queued per stream (two streams) | 256 |
| Proxies listened through | 8, an SMHUB's own included |
| A message from a proxy | 64 KiB; at most 64 raw advertisements read from one, each of at most 62 bytes |
| Connecting to a proxy | 3 s for TCP; 10 s for a whole session start (4.5 s in the set-up flow) |
| A silent proxy | pinged after 60 s, given up 15 s later; connected again after 1, 2, 5, 10, 30, then every 60 s |
| Searching for proxies | 3 s; 64 devices listed |
| Of one advertisement | 8 entries of manufacturer or service data of at most 255 bytes each; a name of 64 characters |
| What a device reports | 64 readings and buttons |
| An unchanged reading | once a minute |
| Signal strength and distance | the strongest radio of the last 30 s; every 30 s, or at once on a change of 10 dB |
| Offline | 15 minutes after a device is lost or forgotten, or unheard through proxies and discovery |
| Away (a tag) | lost by the monitor (120 s), 90 s after BlueZ forgot it, or 120 s unheard through proxies and discovery |
| Memory cap | 32 MiB |

## Simulated radio

On a machine without Bluetooth, `--fake-radio` hears made-up devices every
2 s: a BTHome thermometer, an encrypted BTHome door sensor with a button
(key `231d39c1d7cc1ab1aee224cd096db932`), an encrypted Xiaomi LYWSD03MMC
(bind key `b2d46f0b4ed6c1b7ad38ec8bf5ac07f4`), a RuuviTag, an iBeacon tag
that changes its address, a Govee H5075 that is heard only while the
module scans actively, a SwitchBot Meter whose battery is heard only then,
a SwitchBot Contact Sensor and a SwitchBot Bot heard only then, and a
phone that sends nothing the module reads. It is for development and
tests.

## How it is verified

- Every decoder against the published examples: bthome.io's example
  advertisement, its table of objects and factors (gas as uint24 and
  uint32, water and the volume flow rate as its examples write them, the
  flow the meter's its advertisement holds, alone or beside both a flow
  of the device's one meter, a second gas meter `gas_2`), and the encrypted
  example of its encryption page (cipher text and tag to the byte);
  version 1, plain and encrypted; Ruuvi's published examples of formats 3
  and 5, and every value marked as not available; MiBeacon plain and
  encrypted (version 5), the MAC check, sensors' objects; iBeacon and the
  distance; Govee's layouts, below zero and the error flag; SwitchBot's
  layouts from its BLE document, against the advertisements of a Meter, a
  Meter Pro CO2 (725 ppm), a Bot, a Curtain and a Lock recorded in an
  open-source SwitchBot integration's tests (Apache-2.0): both halves of a
  thermometer, a passive scan's manufacturer data alone, below
  zero, the Contact Sensor's door and motion, an encrypted one, the Bot's
  switch mode, the Curtain's position, the Lock's state.
- End to end with the simulated radio's SwitchBot devices: the Meter and
  the Contact Sensor listed with what they report and added
  (`climate_sensor`, `contact_sensor`, maker SwitchBot), their readings and
  battery, the door opening and closing; the Bot listed as not read.
- BlueZ's device properties as the D-Bus library gives them: manufacturer
  and service data in variants, a 128-bit UUID that is not read, paths
  under another adapter.
- End to end with the simulated radio, the test acting as the core: the
  list of what is heard (every family, not the phone; the model of an
  encrypted Xiaomi; Govee only while scanning actively), adding each kind
  of device, a wrong key refused and the right one taken, readings, a
  tag's presence and distance, a button press and the part it adds,
  changing a key, refused commands, a backup, removal, and the devices
  back after a restart, keys and all.
- The proxy's messages both ways (the subscription, raw batches, the older
  form taken apart, the scanner's state and mode) and raw advertisement
  data (bthome.io's example advertisement, an iBeacon, names, padding,
  broken structures), unit tests.
- End to end with two fake proxies (the fake ESPHome device of the ESPHome
  module's tests, made a proxy) beside the simulated radio: an SMHUB's own
  found by itself with the factory key and listened through, raw; an
  ESP32 added in "Bluetooth proxies" by address, a short key and a wrong
  key refused, the right one taken; a thermometer heard through both
  listed once, with the stronger proxy, added and read; the simulated
  radio's thermometer also heard by a proxy, one device with that proxy's
  stronger signal; the ESP32 asked to scan actively while listening and
  given its mode back after, the SMHUB's own never asked; removing the
  ESP32 (it is unsubscribed) and turning the SMHUB's own off, which a
  restart keeps.
- On an SMHUB Essential with BlueZ 5.79, the module run as the
  user `homesm` with the core's arguments: it connected to the system bus
  and said "BlueZ is not running", because the hub's Bluetooth proxy held
  the radio (`bluetooth_proxy_mode` `hci`). With BlueZ started by hand it
  woke by itself, its calls to BlueZ were answered (so the hub's policy
  admits `homesm` without a group), and it said "BlueZ has no Bluetooth
  adapter", since the proxy still held the radio; with BlueZ stopped again
  it said so at once. It held 0.5 MiB of its own memory (`RssAnon`) and two
  threads. Not tried there, because the radio stayed with the hub's proxy:
  the advertisement monitor, discovery, and real devices.
- On an SMHUB Essential through the hub's own proxy (OS 1.0.2, `smhub-broker`
  1.0.5-1~dev3, `bluetooth_proxy_mode` `hci`), on 2026-11-07, with a core
  of its own and the module as the user `homesm`: the module found the
  proxy by itself and connected with the factory key; the proxy reported
  every feature (flags 0xFF: raw advertisements, scanner state and mode,
  active connections among them) and the older proxy version 5, and the
  module subscribed to raw advertisements. Health said "Listening through
  the hub's own Bluetooth proxy; 0 devices.", with the network
  `rtos-smhub-123456`, "raw advertisements". The module held 0.7 MiB of its
  own memory (`RssAnon`) and two threads, and used 0.05 s of CPU in
  14 minutes. "Bluetooth proxies" listed the hub's own proxy; its search
  found one ESPHome device on the hub's network, the hub itself, marked as
  already listened through; tried at its network address without a key,
  it answered nothing ("It did not answer in time": the broker does not
  refuse a plain session, it stays silent). Turning the module off ended
  the session.
- **What was heard on the hub: nothing.** In 14 minutes of an open "Add a
  Bluetooth device" conversation the module listed no device, and a test
  client subscribed to the same proxy for 3 minutes, scanning passively,
  got no advertisement at all. Asked by that client to scan actively, the
  proxy passed on two advertisements of one device, of none of the six
  families, and its radio reset 17 times ("NimBLE: Host reset,
  reason=12", "Failed to start discovery, rc=21") until the session
  ended; this is why the module never asks an SMHUB's own proxy to scan
  actively. The proxy sent no scanner state, though its flags say it can.
  So neither a real sensor nor a real advertisement has been read through
  a proxy, the hub's own or an ESP32 (none was on the network).

## What it does not cover

- Connecting to devices: SwitchBot's Bot, Curtain and Lock, whose
  connection is designed above, not built; devices that must be read
  over a connection (the Xiaomi LYWSD02's history, Govee's own history)
  and others that are commanded (lamps, the Govee meat probes' alarms).
- SwitchBot's other devices (its hubs, plugs, humidifiers, blind tilts,
  roller shades, leak sensors and remotes), its encrypted advertisements,
  and the Bot's, Curtain's and Lock's state while they cannot be added.
- BTHome's dimmer and command objects, and readings with no capability in
  the catalogue: soil moisture and conductivity of plant sensors, TVOC in
  µg/m³, acceleration, weight, a volume of no medium (0x47, 0x48, 0x4E) and
  a volume stored (0x55), and others; MiBeacon's buttons,
  formaldehyde and consumables; Ruuvi's acceleration and movement counter
  and its newer formats (6, E1); Govee's meat probes, buttons and leak
  sensors.
- MiBeacon's older encryption (versions 2 and 3) and its mesh
  advertisements.
- Phones as presence: their addresses change and they advertise nothing
  that says who they are.
- An adapter other than BlueZ's first one.
- Through proxies: connections to devices (a proxy's active connections),
  a proxy's own entities (they are the [ESPHome module](esphome.md)'s),
  service data with a 32-bit or 128-bit UUID, and asking an SMHUB's own
  proxy to scan actively.
