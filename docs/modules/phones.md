# The phones module

The module `phones` ("Phones on the Wi-Fi") finds a household's phones on
the home network and reports each as a device of kind `phone` with one part,
`main`, carrying `presence` (`present`), so the core can make a phone a
person's presence source ([people and presence](../contracts/api.md#people-and-presence)).
It is for homes without HomeSM's own phone app; it is less certain than the
app's arriving and leaving, and the core adds the person-level leave delay
on top of it. It is a role of the HomeSM executable (`homesm module phones`)
and speaks the [module protocol](../contracts/module-protocol.md). It offers
`setup` and `remove`, and one set-up flow, `add` ("Add a phone").

A phone is followed by its per-network **private MAC** alone. The module
keeps no name, room or right: the core links a phone to a person, on the
person's page under "How HomeSM knows" (`PUT /people/{id}/presence`), and
the phone is then that person's and the administrators' alone. The core
offers the module when a person chooses it under "Add a device"; choosing a
network device offers it, as it finds phones on the home network.

A home whose Wi-Fi is a UniFi system or a FRITZ!Box can follow a phone
through it instead: the [UniFi](unifi.md) and [FRITZ!Box](fritz.md) modules
report each phone a person picks from the devices their router sees as a
`phone` with `presence`, the same way, from what the router knows of it
rather than by asking it. Both work beside this module.

## Where it belongs

Presence from phones on the Wi-Fi is one small integration for the local
network ([architecture.md, "How many, and where each kind lives"](../architecture.md#how-many-and-where-each-kind-lives)),
a process of its own as every module is, with a capability (`CAP_NET_RAW`)
that no other module gets for it
([Privileges](#privileges)). It runs on Linux, where it reads the kernel's
neighbour table; on other systems it says so in its health and does nothing,
and the workspace still builds there.

## MAC randomisation, in plain words

A phone no longer shows the address printed on it. iOS 18 and Android 10 and
newer make up a **random MAC address for each Wi-Fi network** and keep it
fixed for that network, so a shop's Wi-Fi cannot follow a phone from visit to
visit. For the home network the phone keeps one steady private address, which
is what this module follows. The set-up text asks the person, on an iPhone,
to keep **Private Wi-Fi Address** set to **Fixed** for the home network, not
Rotating; a rotating address changes every so often and HomeSM loses the
phone. A private address has the "locally administered" bit set, so it is not
a maker's address and an OUI lookup tells nothing about it: the module does
not ship a maker table, and a candidate is shown by its address, not a brand.

## How it sees a phone, without polling where it can

- **The kernel's neighbour table,** read over rtnetlink (`NETLINK_ROUTE`):
  one dump at start, then its changes pushed through the `RTMGRP_NEIGH`
  multicast group as the kernel resolves, ages and forgets neighbours. This
  needs no privilege. A neighbour with a MAC and a live state (reachable,
  stale, delay, probe, permanent) counts as an answer; an incomplete or
  failed entry does not. Where rtnetlink cannot be opened, the module reads
  `/proc/net/arp` instead, once each probe round (it pushes nothing, so it
  is read on the probe timer), IPv4 only: a complete entry with a MAC counts
  as an answer, and the health says where the table comes from.
- **One probe per followed phone every 30 seconds, on an exact timer:** a UDP
  datagram to the phone's last address (discard port 9). The kernel then
  resolves the address by ARP for IPv4, or a neighbour solicitation for IPv6,
  and the neighbour table says whether the phone answered. A phone asleep
  keeps answering ARP where it no longer answers a ping, so it stays present.
  A phone pushes nothing, so a timer is the only way to learn it is gone, as
  for [printers](printer.md). The probe is unprivileged.
- **Its ARP broadcasts, where it may listen:** with `CAP_NET_RAW`, a packet
  socket the kernel delivers **only ARP frames** to (`AF_PACKET`,
  `ETH_P_ARP`). A phone that joins the network checks and claims its address
  by ARP, so an arrival shows within a second; the socket costs nothing while
  the network is quiet. Any ARP a followed phone sends counts as an answer.
  Only an **ARP probe** (sender address 0.0.0.0, RFC 5227) or an
  **announcement** (sender address equal to the target, a gratuitous ARP)
  counts as joining, for "Just joined" while adding a phone; the ordinary
  requests and replies of a router or another busy device do not.
- **A phone that came back on a new address** is looked for by a sweep: while
  a followed phone is away, at most every 5 minutes, a UDP datagram to each
  address of the machine's IPv4 networks, at most 1,024 addresses at 50 a
  second. The sweep runs only while a phone it follows is away, and never
  otherwise.

**Gone.** A phone's `present` turns false 10 minutes after its last answer (a
module option, 2–30 minutes), since phones sleep and miss a probe or two. The
core adds the person's own leave delay after that, and does not flap. Each
phone reports this hold as `presence`'s `away_after` (`PT10M`), so a
person's page can say how long leaving takes.

**After a restart, and while no core listens.** A phone is unknown when the
module starts. Its delay counts from the moment a core subscribes: a phone
that answers in that time is present, one that does not is reported away
once the delay has passed, not left unknown. While no core is subscribed the
module sends no probes, so no phone's delay runs; when a core subscribes
again, the delay counts from then and the module sends each phone's hold and
known presence again.

## Privileges

Listening for broadcasts and sending raw frames need `CAP_NET_RAW`. Reading
the neighbour table and the UDP probes do not. So the module runs as its own
process and holds that capability alone; the core never does. There are two
ways it runs:

- **Full mode.** The supervisor starts it as its own process with an
  **ambient `CAP_NET_RAW`** and the core connects to it instead of starting
  it (the core's `--service-module phones`). It then reads the neighbour
  table, probes, and hears arrivals. Its health says "full mode". The
  service passes `--service`: a module the core starts ends when the core's
  pipe on its standard input closes, and under a service manager that input
  is `/dev/null`. With `--service` the module does not watch its input; it
  runs until it is stopped (SIGTERM), keeps its socket while the core comes
  and goes, and logs its mode and capabilities when it starts.
  - On a Linux machine (systemd), a second unit `homesm-phones.service` runs
    it as `User=homesm` with `AmbientCapabilities=CAP_NET_RAW` and
    `CapabilityBoundingSet=CAP_NET_RAW` ([packaging/linux](../../packaging/linux/)).
  - On an SMHUB (OpenRC), a second service `homesm-phones` runs
    `homesm module phones --service` as the `homesm` user with `capabilities="^cap_net_raw"`
    (`supervise-daemon` sets it as an ambient, inheritable and bounding
    capability), so only that process has the right, not the core
    ([packaging/smhub](../../packaging/smhub/)).
- **Reduced mode.** When the core starts the module itself (no service, no
  capability), it still works: the neighbour table and the UDP probes, which
  catch a phone within the 30-second probe and the 10-minute gone window, but
  not within a second of joining. Its health says so. This is what a plain
  install, or a developer's machine, gets until the service is set up.

The module tells the two apart by reading its own effective capabilities
(`/proc/self/status`) and by whether the packet socket opens.

## Adding a phone

1. `setup.start` with `add` lists what is on the home network now that may be
   a phone, **newest first**, each by its address and MAC, marked
   **"private address"** or "fixed address", and **"Just joined"** when it was
   heard joining (an ARP probe or announcement) in the last 20 seconds. When the person opens the page on
   the phone they are adding, over the home Wi-Fi, the core passes that
   phone's address (`setup.start`'s `client_address`,
   [module protocol](../contracts/module-protocol.md#set-up-conversations)),
   and its entry is put first and marked **"This phone (the device you are
   using)"**. The text asks the person to turn the phone's Wi-Fi off and on so
   it reappears marked "Just joined", and explains Private Wi-Fi Address.
2. The person picks their phone (or "Look again" to refresh after toggling
   Wi-Fi). The module follows it by its MAC and answers `done`; the phone
   appears as a device at once and becomes present at the next reading.
3. An empty list says a phone on a guest network, a separate VLAN or behind
   client isolation cannot be seen from here.

The conversation proves on request that the person holds the phone
(`possession` `on_request`,
[module protocol](../contracts/module-protocol.md#who-holds-the-device)):
started with `possession: true`, as for a flat's people in a building, it
lists only the phone the page is open on and those marked "Just joined",
and refuses any other choice, so a flat never adds a neighbour's phone.

The module keeps no name: a candidate's name from mDNS is not stored, and a
phone is followed by its address alone.

## The device

| Field | From |
|---|---|
| id | `phone_` and the MAC's twelve hexadecimal digits (`phone_a66212345601`), the same across restarts |
| identifier | `mac`: the address as `a6:62:12:34:56:01` |
| kind | `phone` |
| availability | `online` (the device exists; `presence` says home or away, not whether the phone is reachable) |
| part | `main` with `presence`: `present` true while the phone answers, false 10 minutes after its last answer; `away_after` that hold |

A phone takes no commands: any is refused with 1002. The module reports one
network, `home`, without a `type` (a connection of its own, shown on the
modules' technical page), whose detail says the mode and whose count is the
phones followed.

## Its file

`phones.json` in the data folder, format 1, written whole through a temporary
file: the leave delay in minutes and, for each followed phone, its id, its
MAC and the addresses it last answered at. It holds no name. `backup` copies
it. A file that cannot be read leaves the module without phones, its health
`degraded` with the reason, and the file untouched (a restart after it is
fixed reads it again).

## Limits

| Limit | Value |
|---|---|
| Phones followed | 16 |
| A probe each | 30 s, on an exact timer |
| Gone after | 10 min without an answer (option 2–30 min) |
| A sweep | at most every 5 min while a phone is away, 1,024 addresses at 50 a second |
| Candidates listed; addresses kept per phone | 256; 4 |
| Open set-up conversations | 8 |
| Memory cap | 32 MiB |

## Where it works, and where it does not

Phones on the same network as the machine, over IPv4 (IPv6 where the phone
has a routable address); not a phone on a guest network, a separate VLAN or
behind client isolation. Linux only: on Windows, macOS and Android the module
is there, reports in its health that it is not supported, and does nothing.

## How it is verified

| What | On what |
|---|---|
| Arriving at once, leaving after the delay, a return cancelling leaving, a first state not firing, the delay clamped to 2–30 min, the 16-phone limit, candidates newest-first with the one that just joined and the person's own marked | unit tests (`tracker.rs`, `setup.rs`) |
| Neighbour messages (new, stale IPv6, incomplete, removed) read from raw netlink bytes; `/proc/net/arp` as Linux shows it (complete, incomplete, a stray line); an ARP frame's sender read, joining (probe, announcement) or only heard (request, reply); a sweep bounded to the limit | unit tests (`linux.rs`) |
| The whole module as the core sees it, against a **fake engine** (a fake neighbour table and arrival listener): `hello`, snapshots, `subscribe`; the `add` flow; a phone that answers the table becoming present; backup; removal | `src/tests.rs` |
| The store round-trips and refuses an old format | unit test (`store.rs`) |

Not verified: the live listener and raw probes against real iPhones and
Android phones on the machine's Wi-Fi; IPv6 neighbour solicitation beyond the
UDP-probe path; the sweep against a real phone that changed address.

The times are starting values, not measured against real iPhones and
Android phones: a phone gone 10 minutes after its last answer, a leave
delay of 2 minutes, a home confirmed empty after 10 minutes of quiet. Open
until they are measured for a week on the Wi-Fi of the home's machine, with
the phones asleep, in a pocket and at the edge of the Wi-Fi: how long a
phone is unseen while its person is home, how long after leaving it is
gone, and how often a person would flap between home and away.
