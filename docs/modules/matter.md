# The Matter module

Stage: dev build ([where it stands](../README.md#where-it-stands)).

The module `matter` connects Matter devices on the home network: over Wi-Fi
and Ethernet, and over Thread through a Thread border router. It is mtsm,
a Matter controller in Rust, in its module role: a program of its own
(`mtsm`, built with the feature `homesm-module`) that runs the controller in
its process and speaks the [module protocol](../contracts/module-protocol.md)
through HomeSM's module kit. Its source is the mtsm repository
(`src/homesm/`, described in its `docs/homesm-module.md`), which has releases
of its own on GitHub; [`subsystems.lock`](../../subsystems.lock) names the
one a HomeSM package carries
([CI](../development/ci.md#how-a-subsystems-release-reaches-the-lock-file)).

## Starting it

```text
mtsm module --endpoint <socket or pipe> --data <folder> [--memory-mib <n>] [--core-uid <uid>]
```

The core starts it when the program is installed: `mtsm` next to the HomeSM
program, or the file `--mtsm` or `HOMESM_MTSM` names ([running](../running.md)). Inside
the process run only the Matter controller: no HTTP API, web UI, MQTT or
WebSocket starts. It uses the home network (UDP for Matter, mDNS to find
devices) and, on Linux, the Bluetooth adapter through BlueZ to commission a
new Wi-Fi or Thread device.

## Networks

Each Matter network is a fabric of its own: its own root of trust and its own
devices. The module reports every one as a network of type `matter` in
`health`, so that several homes of one installation each have their own. A
device is added with its setup code (the QR code `MT:…` or the 11- or
21-digit code on the device or its box, or the code another app gives when it
shares the device); Matter has no pairing window. The module's set-up
conversations add devices, create and rename networks, and set the Wi-Fi
credentials and the Thread dataset new devices are given.

## Devices

A device's id is its network and its node id. Its maker, model, versions and
kind come from the device (Basic Information and its Matter device types). A
bridge's devices are devices of their own, `via` the bridge. Each endpoint is
a part; the standard clusters map to the catalogue's capabilities, which
record their Matter cluster.

Energy follows the device's own directions. Electrical Energy Measurement's
CumulativeEnergyImported is `energy_meter`'s `imported` and
CumulativeEnergyExported its `exported`, each where the device counts it, so
an endpoint that counts only what it produced reports `exported` alone;
ActivePower is the power as the device signs it, below zero while energy
goes out. A Solar Power device (0x0017) is a `solar_inverter`, a Heat Pump
(0x0309) a `heat_pump`, and a Battery Storage device (0x0018) a
`home_battery`; the device type of what an endpoint is wins over a Utility
one beside it, so an endpoint that lists an Electrical Sensor (0x0510) first
is still a home battery or a solar inverter. A home battery's Power Source is
its `energy_storage`, never a `battery`: BatPercentRemaining is its
`level`, BatChargeState's charging and full charge its `state` `charging`
and `full`, and while it is not charging its `state` is `discharging` with
its power below −10 W and `idle` from −10 W to +10 W; above +10 W, with no
power known or without BatChargeState no state is sent. A home battery that
does not tell its level has no `energy_storage`, and then its charge and
discharge are readings of their own ("Battery charged", "Battery
discharged"), never an `energy_meter`, since energy into a part without a
store would be counted as the home's use.

## Backups

`backup` copies the module's database, which holds every network's keys and
the devices' interviews, so a restore keeps the devices without commissioning
them again.

## What it was verified with

- **A simulated device** (matter.js: a light, a temperature sensor, a
  covering and a plug), through HomeSM's own API: added with its code,
  commanded with each command confirmed by its readings, its network stopped,
  started and restarted.
- **The Thread module on a simulated radio:** a network's credentials
  offered, chosen, forgotten and taken when a device is added.
- **Against the data model and the catalogue only:** bridges, buttons,
  thermostats, locks, fans, valves and colours.
- **Not verified:** a real Matter device, and adding one over Bluetooth
  ([targets](../targets.md#not-shown-on-real-hardware)).
