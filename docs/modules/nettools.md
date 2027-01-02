# The network tools module

The module `nettools` ("Network tools") has three tools that work on any
address of the home network and on the home's connection to the internet:
whether a machine answers, waking it with Wake on LAN, and an internet speed
test. It is a role of the HomeSM executable (`homesm module nettools`) and
speaks the [module protocol](../contracts/module-protocol.md). It offers
`setup` and `remove`, and two set-up flows, `machine` ("Watch or wake a
machine") and `speed_test` ("Measure the internet speed").

## Where it belongs

These are small integrations for the local network, by the rules of
[architecture.md, "How many, and where each kind lives"](../architecture.md#how-many-and-where-each-kind-lives).
They share a module because they have no service and no account on the
other end, and need the same few things of the system: a datagram socket for
ICMP echoes, a broadcast for the magic packet, and the internet for the speed
test. The appliances that run a service of their own, with an account, are
other modules: [UniFi](unifi.md), [FRITZ!Box](fritz.md) and the
[home servers](servers.md). The [phones module](phones.md) follows phones by
their MAC address and holds `CAP_NET_RAW`; this module needs no privilege.

## A machine

A machine is one device, added with its address, its MAC address, or both,
and what it is: a computer, a TV, a router, a printer or something else (its
kind). It has one part, `main`:

- **With an address** (an IP address or a host name, looked up each round):
  `reachability` with `reachable`, `round_trip` and `loss`.
- **With a MAC address:** `wake_on_lan` with the command `wake`. A rule's
  step that sends a device a command sends it, and a screen shows it as a
  button (Wake).

Its identifiers are its MAC address (`mac`) and its address (`ip`, or
`vendor` `host:<name>` for a host name). Its id is `machine_` and its MAC
address's twelve digits, or twelve random characters for a machine with an
address only. The same MAC address added again, or the same address of a
machine without one, changes the machine that is there. A machine's device
says it is reached at home (`local`), so a rule that uses it does not need
the internet ([rules](../contracts/rules.md#where-it-runs-what-it-needs)).

### Whether it answers

- **A round** sends 3 ICMP echo requests (a ping), the next as soon as the
  one before is answered or after 1 s; the machine answers when one of them
  comes back. `round_trip` is the mean time of those answered, `loss` the
  share unanswered.
- **On an exact timer:** a round every 30 s, from when the round was due.
  Nothing tells when a machine comes or goes, so asking is the only way.
  After a round without an answer the next one comes after 5 s, and
  `reachable` turns false after two such rounds in a row, so one lost round
  on a busy Wi-Fi does not count. A machine that never answered is reported
  at once.
- **An unprivileged ICMP socket** (`SOCK_DGRAM`, `IPPROTO_ICMP` or
  `IPPROTO_ICMPV6`) where the system allows it: on Linux for the groups in
  `net.ipv4.ping_group_range` (systemd allows every group by default; a
  kernel's own default allows none), on macOS always. The kernel sets the
  echo's identifier and delivers only the answers to this socket's echoes;
  the module checks each answer's sequence number and a payload of its own.
- **Over TCP where it may not:** a connection to ports 80, 443, 22 and 7
  at once, where a refused connection counts as an answer too, since only a
  machine that is there refuses. A firewall that drops what it does not
  serve leaves this unanswered, so the module's health says that it asks
  over TCP and why. Windows asks over TCP.
- **After a wake** a machine with an address is asked every 5 s for 2
  minutes, so the screen shows it coming up.

### Waking it

`wake` sends the magic packet (six bytes of `FF`, then the MAC address
sixteen times) in a UDP datagram to the broadcast address
`255.255.255.255`, port 9, three times 100 ms apart, which every network
adapter of the home network hears. A machine on another network of the home
is reached through that network's broadcast address, given as "Send the wake
to" (`192.168.2.255`, with `:port` when it is not 9). The command ends `sent`:
nothing comes back from a sleeping machine, and its `reachable` turning true
is the confirmation, where it has an address. The machine must allow it in
its firmware and its system; a machine whose power was cut does not wake.

## The internet speed test

One device, `speed_test`, of kind `speed_test`, with one part, `main`:
`speed_test` with `download`, `upload` (bit/s), `latency`, `jitter` (s),
`running` and the command `run`. The maker is Cloudflare, the model "Speed
test", and its identifier `vendor` `speedtest:speed.cloudflare.com`. Its
rules need the internet. It is a service (`service: true`), in the whole
home rather than a room ([API](../contracts/api.md#where-a-new-device-goes)).

- **The service:** Cloudflare's speed test (`speed.cloudflare.com`), which
  Cloudflare publishes with an open library for others to measure with:
  `GET /__down?bytes=N` sends N bytes, `POST /__up` takes them, and each
  answer's `Server-Timing: cfRequestDuration;dur=…` says how long the server
  itself took. Speedtest.net's servers are for Ookla's own apps. Cloudflare
  sees the home's internet address, as any website does; the module sends
  nothing else and keeps no result anywhere but in HomeSM.
- **One connection for the whole test,** kept open, so that the latency is a
  request's time and not a new connection's handshake. The latency is the
  middle of 10 empty downloads, less the server's own time; the jitter the
  mean difference between two in a row. Then downloads of 0.1, 1, 10, 25 and
  100 MB in turn until one lasts 2 s, and uploads of 0.1, 1, 10, 25 and
  50 MB the same way; each speed is the last transfer's. A line of
  100 Mbit/s down and 20 up moves about 36 MB down and 11 MB up; a gigabit
  line up to 136 and 86 MB. A download is counted as it arrives and an
  upload made as it is sent from one buffer of 64 KiB, so the test holds no
  more memory than that.
- **When:** by hand (Measure now), by a rule (its command), and by itself
  every 1, 3, 6, 12 or 24 hours, or never, as chosen when it is added
  (every 6 hours unless chosen otherwise), on an exact timer from the last
  test, which `devices.json` keeps across restarts. A test added with a
  schedule runs once at once.
- **Never by itself on mobile data.** When this machine's default route
  goes through a mobile-data modem (Settings › Connection; the same rule as
  `GET /system/interfaces`, `homesm_base::netif`: `DEVTYPE=wwan`, a modem's
  driver, or a generic USB network driver on a modem maker's device), a test
  due on the schedule is skipped and the next one waits its hours, and a
  rule's `run` is refused (1007) with the reason. A person's goes ahead.
- **The command** is accepted at once and ends `sent`; `running` is true
  while the test runs, and its values change when it ends. A second `run`
  while one runs is refused (1004). A test that fails (the internet down,
  the service refusing) changes no value, and the module's health says why
  until a test succeeds.

## Its file

`devices.json` (format 1) in the module's data folder: each machine's id,
address, MAC address, where its wake goes and its kind; the speed test's id,
its hours between tests and when it last ran. No names: the core keeps
those. Its backup is the folder.

## Limits

| Limit | Value |
|---|---|
| Machines | 64; one speed test |
| A round | 3 echo requests, 1 s each at most; a host name looked up within 2 s |
| Asking a machine | every 30 s; 5 s after a round without an answer; every 5 s for 2 minutes after a wake |
| Not answering | after 2 rounds without an answer |
| A packet read back | 256 bytes |
| A wake | 3 magic packets, 100 ms apart |
| A speed test | 90 s in all; 30 s a request; 10 latency samples; downloads up to 100 MB, uploads up to 50 MB, until one lasts 2 s |
| Messages queued for one task | 4; notes from the speed test 8 |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| An address | 253 characters |

## How it is verified

| What | On what |
|---|---|
| Echo requests with their checksum (IPv4) and type (IPv6); answers matched by sequence and payload, with and without the IPv4 header in front (macOS); loss; this machine answering over ICMP where the system allows it and over TCP; MAC addresses in every usual spelling, group addresses refused; the magic packet and a wake heard three times; the server's own time from `Server-Timing`; latency and jitter; an upload body as long as asked; the default route with the lowest metric; a mobile modem behind it; the store; the forms' checks | unit tests (`ping.rs`, `wol.rs`, `speed.rs`, `homesm-base` `netif.rs`, `store.rs`, `lib.rs`) |
| The whole module as the core sees it: `hello`, snapshots, `subscribe`; a machine with a wrong address asked again; this machine added with its address and MAC address, answering, with its answer time, then woken (the magic packet heard by a socket that stands for the broadcast, the command `sent`); an address of TEST-NET-1 not answering, and refused a wake for having no MAC address; the speed test added with a schedule, running at once against a fake of the service on a local port that sends its bytes at a pace, its download, upload and latency; a rule's run, a second run refused while one runs; on mobile data (the kernel's route table and interfaces as files the test writes) a rule's run refused and a person's run measured; the schedule changed; the file; a removal; a restart with the machines and the test still there | `tests/e2e.rs` |

Not verified: Cloudflare's own service (the test runs against a fake of its
published interface); real machines waking (the packet was checked as it was
sent, not a machine's adapter taking it); ICMP through a real SMHUB's kernel
and its `ping_group_range`; IPv6 echoes beyond their encoding.

## What it does not cover

- Wake on LAN's SecureOn password, and waking over the internet.
- A ping of a port of the person's choosing, and a trace of the route.
- Speed tests against other services (Speedtest.net, M-Lab), and tests of
  more than one connection at once.
