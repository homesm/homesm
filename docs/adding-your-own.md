# Adding something of your own

HomeSM can take in what it does not know yet in several ways. This page
names every one, says what each can and cannot do and which to choose, and
works one through from start to end: a program of your own, in any
language, that announces its devices over MQTT. Nobody needs another
project's documentation for it: every message is on this page.

## Which way

| You have | Choose | It can | It cannot |
|---|---|---|---|
| A device on the home network that answers HTTP or HTTPS, MQTT or Modbus | [a description](#a-description) | read its values, send its commands, be added in "Add a device" by anyone who may configure the home, be shared in the Marketplace | run code; reach a device that needs a protocol of its own |
| One MQTT topic | [an MQTT topic as a device](#an-mqtt-topic-as-a-device) | start rules on its messages and publish to it | be a lamp or a sensor with a kind and a unit |
| A program you write, in any language, that can talk MQTT | [a program that announces its devices](#a-program-that-announces-its-devices) | be any number of devices with sensors, switches, numbers, choices, texts and buttons; run anywhere on the network | use HomeSM's own ways of connecting (Zigbee, Bluetooth); be offered to others |
| A command line on the machine HomeSM runs on | [the Commands module](#the-commands-module) | run it as a command, read what it prints as a sensor, make two of them a switch | run on another machine; be used by someone without the right for it |
| A value on a web page or a web service | [a value from the web](#a-value-from-the-web) | read a number or a text from an address on a timer | send anything back |
| Something outside that should start a rule | [a webhook](#a-webhook) | start the rules that wait for it, with its body | be a device or hold a value |
| A script or a tool that should read or command the home | [the API or the local MCP server](#the-api-and-mcp) | everything its token or connection may, in the home's own terms | add a new kind of device |
| A program for your own home that speaks the module protocol | [a program of your own as a module](#a-program-of-your-own-as-a-module) | anything a module does: devices, networks, set-up conversations | be installed from the Marketplace; be shared with others |
| Support that every home should have | [a built-in module](#a-built-in-module) | anything, shipped with HomeSM | come quickly: it is reviewed and released with HomeSM |

The higher in the table, the less there is to write and look after. A
description needs no program; a program over MQTT needs no knowledge of
HomeSM's insides; a module needs the most.

## A description

A device description is a file (`<id>.device.yaml`) that says how a device
on the home network is read and commanded over HTTP or HTTPS, MQTT or
Modbus: its settings, its values with their units, its commands. A
description may also read a web service at a host it writes out, and may
name what a device announces on the network by mDNS, so that "Add a device"
finds it ([finding a device](modules/described.md#finding-a-device)). It is written in the
app's description editor or by hand, checked when it is saved (a text
that begins with a digit, +, -, . or ~, or is yes, no, on, off, true,
false, y, n or null, is written in quotes), and the
[described-devices module](modules/described.md) reads it; the device is
then added in "Add a device" like any other. The format is in
[device-descriptions.md](contracts/device-descriptions.md), and how to start
in [running.md](running.md#describe-a-device-yourself). A description can be
offered to everyone through the Marketplace, with Share in the description
editor ([sharing from the app](contracts/marketplace.md#sharing-from-the-app)).

It cannot run code, work out a value from several messages beyond what its
templates do, or reach a device that needs a protocol of its own.

## An MQTT topic as a device

"Add an MQTT topic" in the [described-devices module](modules/described.md#mqtt-topics)
makes one topic a device: rules start on its messages and publish to it.
Its device is a message topic: the last message as a text and, when it is
one, as a number; it has no unit and is no lamp or sensor. When you want a
temperature, a switch or a button, announce a device
([below](#a-program-that-announces-its-devices)) or describe it
([above](#a-description)). See also
[running.md](running.md#listen-to-an-mqtt-topic).

## A program that announces its devices

A program of yours, in any language with an MQTT client, publishes to
HomeSM's MQTT broker one retained message that says what its device has,
keeps its states there, and takes the commands HomeSM sends. HomeSM reads
the announcement in the discovery format that many programs already speak
(Zigbee2MQTT, ESPHome, OpenMQTTGateway and others), with the
[MQTT devices module](modules/mqtt.md#mqtt-discovery). The format
is written out here in full; nothing else is needed.

What a device may hold, and what each becomes in HomeSM:

| Component | In HomeSM | What HomeSM sends | Limits |
|---|---|---|---|
| `sensor` | a measurement by its `device_class` and `unit_of_measurement` (temperature in °C, humidity, power, energy and others), else a reading by its unit, or a text without one | nothing | a text reading keeps 255 characters |
| `binary_sensor` | contact, motion, leak, smoke and others by its `device_class`, else an on/off reading | nothing | |
| `switch` | on and off | `ON`, `OFF` (or its `payload_on`, `payload_off`) | needs a `command_topic` |
| `number` | a number with its `min`, `max` and `step` (1, 100 and 1 unless given) | the number put on its step, at most six decimals: `21.5`, a whole number as `22` | the range finite, the lowest below the highest, the step above zero |
| `select` | a choice of its `options` | the option | 64 options at most, 64 characters each; a state not among them is not read |
| `text` | a text | the text | its longest is the smaller of its `max` and 255; the mode `password` is not taken, as its value would be shown and kept in the history; a `pattern` is not checked by HomeSM |
| `button` | a button on the screen; each press is an event rules start from | `PRESS` (or its `payload_press`), never retained | needs a `command_topic` |

Lights, blinds, locks, thermostats, fans and event buttons are read too; the
whole table is in [the module's page](modules/mqtt.md#entities). A component
HomeSM cannot serve is left out and named, with the reason, when the device
is added.

### Step 1: an account on the broker

In **Settings › Advanced › Modules** turn on "MQTT broker" and "MQTT
devices". Then **Settings › Advanced › MQTT devices → Set the MQTT broker**:
choose "HomeSM's MQTT broker". Then **Settings › Advanced › MQTT broker →
Add an MQTT account**: choose **"A program of my own"** and give the
program's name, here `greenhouse`: lower-case letters, digits, `-` and `_`,
a letter first, 32 characters at most. The name is the account's user name
and the start of every topic of the program; a name whose topics are
already HomeSM's, a bridge's or another account's (`zigbee2mqtt`,
`homeassistant` and the like) is refused. The account may publish to
`greenhouse/#`, `homeassistant/+/greenhouse/+/config` and
`homeassistant/device/greenhouse/config`, and subscribe to `greenhouse/#`.
So the program reads and writes only its own topics, and announces only
under its own name, where HomeSM keeps its devices apart from every other
device: an announcement there that names another device's identifiers
makes a device of the program's own. The last step shows the password once,
the address and the port, 1883 (and the TLS port when TLS is on). The
address is this machine's on your network: the one you open HomeSM at in
the browser at home, without its port. One account for each program.

### Step 2: the program

[`greenhouse.py`](../contracts/examples/programs/greenhouse.py), with
[paho-mqtt](https://pypi.org/project/paho-mqtt/) 2 (`pip install
paho-mqtt`). It announces one device with a sensor, a switch, a number, a
choice, a text and a button, keeps their states, and takes every command in
one handler:

```python
"""A greenhouse of one's own on HomeSM's MQTT broker (docs/adding-your-own.md)."""
import json, os
import paho.mqtt.client as mqtt  # pip install paho-mqtt (version 2)

CONFIG = {
  "device": {"identifiers": ["greenhouse"], "name": "Greenhouse", "manufacturer": "Me", "model": "greenhouse.py"},
  "origin": {"name": "greenhouse.py"},
  "availability_topic": "greenhouse/status",
  "components": {
    "temperature": {"platform": "sensor", "unique_id": "greenhouse_temperature", "name": "Temperature", "device_class": "temperature", "unit_of_measurement": "°C", "state_topic": "greenhouse/temperature"},
    "pump": {"platform": "switch", "unique_id": "greenhouse_pump", "name": "Pump", "state_topic": "greenhouse/pump", "command_topic": "greenhouse/pump/set"},
    "target": {"platform": "number", "unique_id": "greenhouse_target", "name": "Target", "min": 5, "max": 35, "step": 0.5, "state_topic": "greenhouse/target", "command_topic": "greenhouse/target/set"},
    "mode": {"platform": "select", "unique_id": "greenhouse_mode", "name": "Mode", "options": ["auto", "manual", "off"], "state_topic": "greenhouse/mode", "command_topic": "greenhouse/mode/set"},
    "note": {"platform": "text", "unique_id": "greenhouse_note", "name": "Note", "max": 100, "state_topic": "greenhouse/note", "command_topic": "greenhouse/note/set"},
    "water": {"platform": "button", "unique_id": "greenhouse_water", "name": "Water now", "command_topic": "greenhouse/water/press"}
  }
}
STATE = {"greenhouse/temperature": "21.5", "greenhouse/pump": "OFF", "greenhouse/target": "22", "greenhouse/mode": "auto", "greenhouse/note": "Tomatoes"}

def on_connect(client, userdata, flags, reason, properties):
    if reason.is_failure:  # a wrong password or name: paho tries again and again
        print("not connected:", reason); return
    client.publish("homeassistant/device/greenhouse/config", json.dumps(CONFIG), retain=True)
    for topic, value in STATE.items():
        client.publish(topic, value, retain=True)
    client.publish("greenhouse/status", "online", retain=True)
    client.subscribe([("greenhouse/+/set", 0), ("greenhouse/water/press", 0)])

def on_message(client, userdata, message):
    value = message.payload.decode()
    print("command:", message.topic, value)  # one line for each command
    if message.topic == "greenhouse/water/press":
        return  # your own code here: water the plants
    topic = message.topic.removesuffix("/set")
    if topic in STATE:  # your own code here: set the pump, the heating ...
        STATE[topic] = value
        client.publish(topic, value, retain=True)

client = mqtt.Client(mqtt.CallbackAPIVersion.VERSION2, client_id="greenhouse")
client.username_pw_set("greenhouse", os.environ["GREENHOUSE_PASSWORD"])
client.will_set("greenhouse/status", "offline", retain=True)
client.on_connect, client.on_message = on_connect, on_message
client.connect(os.environ["HOMESM_HOST"], int(os.environ.get("HOMESM_PORT", "1883")))
client.loop_forever()
```

Run it with the password and the address from step 1. A wrong password or
name prints "not connected" with the broker's reason, and paho tries again.
Each command it receives prints one line, such as `command:
greenhouse/pump/set ON`:

```sh
GREENHOUSE_PASSWORD=<the password> HOMESM_HOST=192.168.1.20 python3 greenhouse.py
```

A real program reads its sensor and publishes the temperature when it
changes, and does its work where the comments say.

### Every message

What the program sends, all retained so that HomeSM finds them whenever it
starts:

| When | Topic | Payload |
|---|---|---|
| it connects (its last will, sent by the broker when the program goes away without saying so) | `greenhouse/status` | `offline` |
| it is connected | `homeassistant/device/greenhouse/config` | `CONFIG` as JSON |
| | `greenhouse/temperature` | `21.5` |
| | `greenhouse/pump` | `OFF` |
| | `greenhouse/target` | `22` |
| | `greenhouse/mode` | `auto` |
| | `greenhouse/note` | `Tomatoes` |
| | `greenhouse/status` | `online` |
| it took a command | the state topic of what changed | the new value, as it came |

It subscribes to `greenhouse/+/set` and `greenhouse/water/press`. What
HomeSM sends, never retained, at QoS 0, and the line the program prints
for each:

| In HomeSM | Topic | Payload | The program prints |
|---|---|---|---|
| the pump turned on | `greenhouse/pump/set` | `ON` | `command: greenhouse/pump/set ON` |
| the pump turned off | `greenhouse/pump/set` | `OFF` | `command: greenhouse/pump/set OFF` |
| the target set to 21.3 | `greenhouse/target/set` | `21.5` (on the step of 0.5) | `command: greenhouse/target/set 21.5` |
| the target raised by its step | `greenhouse/target/set` | `22` | `command: greenhouse/target/set 22` |
| the mode chosen | `greenhouse/mode/set` | `manual` | `command: greenhouse/mode/set manual` |
| the note set | `greenhouse/note/set` | `Peppers` (100 characters at most) | `command: greenhouse/note/set Peppers` |
| "Water now" pressed | `greenhouse/water/press` | `PRESS` | `command: greenhouse/water/press PRESS` |

A command is confirmed when the program publishes the new state on the
state topic before the command's deadline; without it the command ends
unknown. A press is sent and done, as nothing at QoS 0 confirms it: once
it is handed to the MQTT connection HomeSM reports the event
`pressed`, which rules start from, and the time of the last press. Raising
or lowering the number is worked out by HomeSM from the last value the
program published, so the program only ever gets a number to set.

### Step 3: add the device

In **Add a device**, choose **"Wi-Fi or cable"**, then the brand **"MQTT"**
marked "with MQTT devices" (the other "MQTT", with MQTT broker, is the
broker's own). The list shows
"Greenhouse", "Me greenhouse.py, announced on MQTT by greenhouse.py", and
the topics HomeSM will publish to for it: `greenhouse/pump/set`,
`greenhouse/target/set`, `greenhouse/mode/set`, `greenhouse/note/set`,
`greenhouse/water/press`. Choose it. Its parts:

| Part | Capability | From |
|---|---|---|
| `main` | temperature, on and off | `temperature`, `pump` |
| `greenhouse_target` ("Target") | number, 5 to 35 in steps of 0.5 | `target` |
| `greenhouse_mode` ("Mode") | choice of auto, manual, off | `mode` |
| `greenhouse_note` ("Note") | text of at most 100 characters | `note` |
| `greenhouse_water` ("Water now") | button on the screen | `water` |

It is online while `greenhouse/status` says `online`, and offline when it
says `offline`, as the will does when the program stops.

### What to know

- **A device is added by a person,** never by itself: a program that
  announces a device makes it appear in "Add a device", nothing more.
- **Its identity** is the first of `device.identifiers`, within the
  program's name: identifiers announced at `homeassistant/device/greenhouse/config`
  or `homeassistant/+/greenhouse/+/config` make devices of `greenhouse`
  only. Without identifiers each component becomes a device of its own. An
  origin named `homesm` or `Zigbee2MQTT` is not offered here, so name your
  program in `origin`.
- **Changing the components later:** a device added keeps every part it
  has. A new set that keeps them all, and publishes only where it did, is
  taken at once. A set at `homeassistant/device/greenhouse/config` that
  would lose a part is not, and the module's health says, with the
  device's name, "its program now announces another set of components;
  remove the device and add it again to take them". With one config per
  component, a component no longer announced is simply kept, and nothing
  says so. A command to another topic, or with another payload, is not
  taken either, and the health says "its program now announces commands to
  other topics or with other payloads; remove the device and add it again
  to take them". The module's health is under **Settings › Advanced**, at
  the row of "MQTT devices".
- **What the account does not allow is dropped:** with MQTT 3.1.1 (paho's
  default) silently; with MQTT 5 (`protocol=mqtt.MQTTv5`) the broker
  answers a QoS 1 publish with reason 0x87. When a message seems to vanish,
  look at the topic.
- **A command sent while the program is away is lost** (QoS 0): it fails at
  once while the device is known to be offline, and ends unknown otherwise.
  Publish `offline` before stopping, or rely on the will.
- **Topics HomeSM publishes to come from your announcement.** The list in
  "Add a device" shows them before the device is added, and HomeSM
  publishes to no other until the device is removed and added again.
  HomeSM publishes as itself, not as the program's account: a device whose
  listed topics are not the program's own is one to leave out.
- **Another program, another account.** Each program has its own name, its
  own topics and its own password.

The test `the_guide_s_program_announces_its_device_and_takes_its_commands`
in `crates/homesm-mqttdev/tests/e2e.rs` plays exactly these messages,
reading `CONFIG` and `STATE` from `greenhouse.py` and sending the
announcement as `json.dumps` writes it, with the program's last will,
against HomeSM's broker and the module; it sends every command of the table
above and checks the line printed for each, and that this page holds the
program as it is.

## The Commands module

The [Commands module](modules/commands.md) makes programs on the machine
HomeSM runs on into devices: a command people and rules run, a sensor
whose value a program prints, read on a timer, and a switch made of two
commands. It is an administrator's alone, and each of its devices is used
only with a right for it. It cannot reach another machine except through
the programs it runs, and its programs run as HomeSM's own user.

## A value from the web

"Add a value from the web" in the [online services](modules/online.md#a-value-from-the-web)
reads a number or a text from an address on a timer (every 5 minutes to
once a day), a field of a JSON answer or the whole answer, with a secret
header when the service needs one. It only reads.

## A webhook

A rule can start when a request arrives at `/api/v1/webhooks/<id>`: the id
is the webhook's secret, and the request's body (up to 1 KiB) goes with the
run ([rules](contracts/rules.md)). It starts rules; it is not a device and
holds no value. Sending to a service from a rule is a
[web request](modules/messages.md#a-web-service-for-rules).

## The API and MCP

A script or a tool uses the [API](contracts/api.md) with a token a person
makes, limited to what that token may: read values, command devices, run
rules, in the home's own terms (devices, parts, capabilities). An AI
assistant uses the [local MCP server](contracts/mcp.md), which is in testing,
with a connection of its own. Neither adds a new kind of device.

## A program of your own as a module

A program in any language that speaks the
[module protocol](contracts/module-protocol.md) (in Rust, with the module
kit as in [writing a module](development/modules.md)) can do anything a
module does ([your own program as a module](development/own-module.md)). Whoever administers the machine attaches one to
their own home: they start the program themselves, write its id as a line
of the file `developer-modules` in the data folder and start HomeSM again
([running.md, "A program of your own as a module"](running.md#a-program-of-your-own-as-a-module)).
HomeSM connects to the program at its socket and never starts it. While
the module is named and turned on, every page shows "Developer mode: a
program of your own is set up as a module", whether or not the program is running,
and its row says "Your own program, checked by nobody". While the program
is away (not started yet, stopped, or crashed), HomeSM waits for it: the
row says "Waiting for your program", with why in HomeSM's words, and HomeSM
looks again after 5 s, after 30 s and then once a minute, with no failure
counted and no alert, so the program can be stopped and started again at
will. It is for one's own home, and no page of HomeSM attaches it. To give the
same module to others, release it as an app
([a module of your own](development/own-module.md#an-app-to-share)).

## A built-in module

Support every home should have becomes a module in HomeSM itself, by a pull
request to its repository, following [writing a module](development/modules.md),
its contract and its checks. It is reviewed and shipped with HomeSM.
