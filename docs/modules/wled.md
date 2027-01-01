# The WLED module

The module `wled` connects lights and LED strips that run WLED on the home
network. It is a role of the HomeSM executable (`homesm module wled`) and
speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup` and
`remove`, and one set-up flow, `add` ("Add a WLED light").

## How it talks to a light

- **The WebSocket, for everything live.** Each light has one connection to
  `ws://<host>/ws`. WLED sends its whole state and info when the
  connection opens and again on every change, from any source: the WLED
  app, a button on the controller, a preset timer. Nothing is polled.
- **Commands on the same connection.** A command goes out as the JSON that
  WLED's `/json/state` accepts, with `"v": true` so that WLED answers with
  its whole state even when nothing changed. The readings in that answer
  are sent first, with the command's cause, then the outcome `confirmed`
  with what WLED reported ("WLED reported on, level 25 %."). A light that
  only acknowledges (`{"success": true}`) and sends no state before the
  deadline gives `sent`; no answer gives `unknown`; a light that cannot be
  reached gives `failed`.
- **HTTP for what WLED does not push.** At each connection: `/json/info`
  (what the light is and can do), `/json/eff` (its effects) and
  `/presets.json` (its presets). The presets are read again when the light
  shows a preset the module does not know.
- **A light that goes away** is seen when its connection closes, or when a
  ping sent after 60 s of silence gets no pong within 15 s (a light that
  loses power closes nothing). It is reported `offline` and its values
  `unavailable`; the module connects again after 1, 2, 5, 10, 30 and then
  every 60 seconds. After three failures in a row, and after every 20 more
  while it stays away, it also asks the network for WLED lights (at most
  every 5 minutes) and follows a light that answers with the same MAC
  address at a new address.

## Adding a light

The `add` flow starts with a progress step while the module asks the
network: one mDNS question for `_wled._tcp.local` sent to 224.0.0.251:5353
from an ordinary port, so that lights answer this module directly, and
3 seconds of listening. Each light that answers is asked for `/json/info`.
The next step arrives as `setup.updated`: a choice of the lights found
(name, address, LED count) and "Enter an address". The address form takes
an IP address or a host name, with `:port` when it is not 80; the module
asks that address for `/json/info` and adds the light, or shows the form
again with what went wrong. A light that is already added gets its new
address.

A choice is answered with `{"choice": "<id>"}`, the form with
`{"address": "192.168.1.50"}`.

## The device

| Field | From WLED |
|---|---|
| id | `wled_` and the MAC address: `wled_a842e3c3a1b2`, the same across restarts and new addresses |
| identifier | `mac`, `a8:42:e3:c3:a1:b2` |
| maker, model | WLED; "WLED on ESP32" from `info.arch` |
| versions | software `info.ver`, hardware `info.arch` |
| kind | `light` |
| label of the main part | the light's own name, `info.name` |

One part, `main`, the light's main segment:

| Capability | When | Values | From WLED |
|---|---|---|---|
| `onoff` | always | on | `on` |
| `level` (transition) | always | level | `bri` 1–255 as 0–100 %: 0 % is the lowest the light shows |
| `color` | the light has colour (`info.leds.lc` bit 1) | color | the main segment's first colour, as `rgb` |
| `color_temperature` | the light has adjustable white (`lc` bit 4, or `cct` on older versions) | kelvin, 1,900–10,000 K | the segment's `cct`, 0–255 from warm to cool, as 1,900 K + 32 K per step |
| `light_effect` | the light lists effects | effect, speed | the segment's `fx` by name from `/json/eff` (reserved numbers left out of the options); `sx` 0–255 as 0–100 % |
| `stored_scenes` | the light has presets | current | `ps` by preset name; no preset (`-1`) is reported as no value |
| `signal` | always | strength, quality | `info.wifi.rssi` in dBm, `info.wifi.signal` in % |

Presets are named by their `n`; one without a name is "Preset n", and two
with the same name are told apart by their number.

## Commands

| Command | Sent to WLED |
|---|---|
| `turn_on`, `turn_off`, `toggle` | `{"on": true}`, `{"on": false}`, `{"on": "t"}` |
| `set_level` | `{"on": true, "bri": 1–255}`: setting a level turns the light on |
| `set_color` | `{"seg": [{"id": <main>, "col": [[r, g, b]]}]}` |
| `set_color_temperature` | `{"seg": [{"id": <main>, "cct": <kelvin>}]}` |
| `set_effect` | `{"seg": [{"id": <main>, "fx": <number>, "sx": 0–255}]}` |
| `stop_effect` | `{"seg": [{"id": <main>, "fx": 0}]}` |
| `recall` | `{"ps": <preset number>}` |

A `transition` adds `"tt"` in tenths of a second. Every command is checked
first against the catalogue and the light's own lists: an effect or a
preset the light does not have, a kelvin outside its range, is refused with
1003 and never sent; a command of a capability the light does not have,
with 1002.

## Its file

`lights.json` in the module's data folder, format 1: for each light its
id, MAC address and address, and what it could do when last seen (its own
name, WLED version and chip, colour and white, effects, presets), so that
it is described the same while it cannot be reached. It is written whole,
through a temporary file, when a light is added, removed, moves or changes
what it can do. `backup` copies it. A file that cannot be read leaves the
module without lights, its health `degraded` with the reason, and the file
untouched.

## What it was verified with

- **A stand-in for a WLED light** that answers over HTTP and the WebSocket
  as WLED 0.14 does.
- **Not verified:** a real WLED light ([targets](../targets.md#not-shown-on-real-hardware)).

## Limits

| Limit | Value |
|---|---|
| Lights | 64 |
| Commands waiting for one light's answer | 16; queued for its task, 16 more |
| A message from a light | 64 KiB |
| `/json/info`, `/json/eff`, `/presets.json` | 32, 64, 256 KiB |
| Effects, presets per light | 400, 250 |
| One HTTP request | 3 s to connect, 6 s in all |
| Lights found in one search | 64 |
| Open set-up conversations | 8; one left alone for 30 minutes ends |

## What it does not cover

Segments other than the main one, palettes, the separate white channel of
RGBW strips, the nightlight, sync between lights, and lights built without
WLED's WebSocket. Lights that answer the mDNS question only by multicast
are not found by the search and are added by address.
