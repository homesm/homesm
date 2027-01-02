# The Thread module

Stage: dev build ([where it stands](../README.md#where-it-stands)).

The module `thread` runs the home's Thread networks: a Thread border router on
each radio, which Matter devices on Thread (and other Thread devices) use. It
is thsm, a Thread system manager in Rust, in its module role: a
program of its own (`thsm`, built with the feature `homesm-module`) that runs
the Thread stack on OpenThread radio co-processors and speaks the
[module protocol](../contracts/module-protocol.md) through HomeSM's module
kit. Its source is the thsm repository (`src/homesm/`), which has releases
of its own on GitHub; [`subsystems.lock`](../../subsystems.lock) names the
one a HomeSM package carries
([CI](../development/ci.md#how-a-subsystems-release-reaches-the-lock-file)).

It offers `setup`, with three set-up flows: `network` ("Add a Thread network",
purpose `network`, connects `thread`), `network_settings` ("Change the Thread
network") and `joiner` ("Let a device join with its joiner code"); each
network lists the last two in its `setup`. It reports no devices: a Matter
device on a Thread network is the [Matter module](matter.md)'s, which takes
the network's credentials from this module (below).

## Starting it

```text
thsm module --endpoint <socket or pipe> --data <folder> [--memory-mib <n>] [--core-uid <uid>] [--service]
```

Its border routing needs rights the core does not hold: `CAP_NET_ADMIN` for
its Thread interfaces (`wpan0`, `wpan1`, …) and their routes, `CAP_NET_RAW`
for router advertisements on the home network. It therefore runs as its own
service with those two capabilities, and the core connects to it
(`--service-module thread`): with the Linux units, `homesm-thread.service`
runs it and `homesm.service` gets `--service-module thread`; on an SMHUB
the service is `homesm-thread`, and the package's service script adds
`--service-module thread` when `thsm` is installed. `--service` keeps it running with no input; started
by the core, it ends when the core's pipe on its standard input closes. Started
by the core without those rights, its networks run but without a Thread
interface: nothing on this machine reaches their devices.

Inside the process run only the Thread networks and their border routing. No
HTTP API, web UI or MQTT starts, and nothing is fetched from the internet. It
opens its radios' serial ports or network addresses, its endpoint, the
credentials socket, and on the home network mDNS (`_meshcop._udp`, and the
services Thread devices register) and router advertisements.

## Radios and networks

A radio is one with OpenThread RCP firmware (Spinel over HDLC, 460,800 baud):
a USB stick, an SLZB device that serves one over the network, or an SMHUB
radio flashed with it. The module runs several Thread networks at once, a
radio each (at most 8), each with its own Thread interface.

`health` lists every network: type `thread`, its name as title, its radio
(`Thread radio at /dev/ttyS1 (OPENTHREAD/1.3.0.1; CC13XX_CC26XX)`), its
channel, its devices (the other routers and the children it serves), `backup`,
and no `pairing`: devices join a Thread network through Matter's set-up or
with a joiner code. Its state is `running` when the border router is in its
Thread network, `starting` while its radio opens or it looks for its network,
`stopped` with a radio that holds no Thread network yet ("form a new one or
restore one in its settings"), and `failed` with the reason when the radio
does not answer.

The home network the border router serves is the interface the default route
goes through, found at each start. It advertises a prefix of its own for the
Thread devices (the OMR prefix) and a route to them, so that this machine and
the home network reach them, and announces each network over mDNS as Thread
border routers do.

## Set-up

### `network`: add a Thread network

1. **The Thread radio** (form): `name` and `radio` (`/dev/ttyS1`, `COM3`,
   `192.168.1.20:6638`, or a full address: `serial://…`, `tcp://…`). The
   radio ports found on this machine are named in the field's description.
   A radio another network uses gives an `error` step.
2. **Starting the radio** (progress): the network is added and its radio
   opened; within 40 s it answers as an OpenThread RCP, or an `error` step
   says why (often Zigbee firmware on the radio) and the network is not kept.
3. **A new Thread network or an existing one?** (choice): `form` asks for an
   optional Thread network name (at most 16 characters) and channel (11 to
   26) and forms a new network with new credentials; `restore` asks for an
   active operational dataset in hex (TLVs, as OTBR's `dataset active -x`,
   another home automation system or a phone export it) and takes the
   network over, so its devices stay on it.
4. **The Thread network runs** (done, as `setup.updated`): its name, channel
   and PAN ID. A network that did not come up in 30 s gives an `error` step.

### `network_settings`: change a network

Started with the network's id: a network with a Thread network offers **Show
its Thread credentials** (the active dataset in hex, for a phone or another
Matter controller), **Move it to another channel** (its devices move along 30
seconds later, through a pending dataset), **Change its radio or name** (the
network starts again on the radio; the Thread network stays the same),
**Remove this network** (after a confirmation; its credentials stay in the
data folder) or **Leave it as it is**. A network whose radio holds no Thread
network offers forming a new one or restoring one instead of the first two.

### `joiner`: let a device join with its joiner code

For a Thread device that joins with a joiner code (PSKd), not a Matter device:
which network (with several running and none named), then a form with `code`
(6 to 32 digits and capital letters, not I, O, Q or Z) and an optional
`eui64`. The network lets that device (or any device with the code) in for 5
minutes; the progress follows it (connecting, accepted, given the
credentials), and **The device joined** ends it once it attached. A wrong code
ends with "The device could not join".

## The Thread credentials for the Matter module

The module serves a local socket next to its endpoint,
`<runtime dir>/modules/thread-credentials.sock` (the Matter module finds it
next to its own endpoint), with file mode 0600: only the user the core and
its modules run as connects. It speaks HTTP/1.1 with the reads of the
OpenThread border router's REST API, per network, and nothing changes through
it:

| Request | Answer |
|---|---|
| `GET /networks` | every network: `id`, `name`, `state` (`leader`, `router`, `detached`, `disabled`, …), `networkName`, `extPanId`, `panId`, `channel`, `hasDataset` |
| `GET /networks/<id>/node/dataset/active` | the active dataset: hex TLVs with `Accept: text/plain`, JSON otherwise; 204 when there is none |
| `GET /networks/<id>/node/state` | the border router's role, as JSON text (`"leader"`) |
| `GET /networks/<id>/node`, `…/node/ba-id`, `…/node/ext-panid`, … | as OTBR answers them |
| the same without `/networks/<id>` | for the first network |

A write answers 403. Unix only: on Windows there is no such socket.

## Its data

The data folder holds `thsm.toml` (the networks: their radios, names and
Thread interfaces, written by the set-up conversations) and
`networks/<id>/state.json` (each network's dataset, frame counters, children
and border routing state). A backup is a copy of both, each network's state
as its network writes it at that moment, so a restored home keeps its Thread
networks and their devices stay on them. Removing a network keeps its state as
`networks/<id>.removed-<time>`.

## What it was verified with

- **As HomeSM's module, on OpenThread's simulated radio:** a network formed
  through its set-up conversation, a stock OpenThread device joined with a
  joiner code, the network's map, its credentials, the socket for the Matter
  module, and the network stopped, started and restarted, also across a
  restart of the module.
- **thsm on its own, over the air:** on the two radios of an SMHUB and with
  the one of an SLZB-Ultima3, with OpenThread's own nodes joining.
- **Not verified:** the module in HomeSM on a real radio, and a Matter device
  on its network ([targets](../targets.md#not-shown-on-real-hardware)).
