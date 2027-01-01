# The Tailscale module

The module `tailscale` puts the machine on a tailnet, so that people and their
devices signed in to the same tailnet reach HomeSM from anywhere, as the
tailnet's access rules allow. It is tssm, a Tailscale node in Rust,
in its module role: a program of its own (`tssm`, built with the feature
`homesm-module`) that runs the node in its process and speaks the
[module protocol](../contracts/module-protocol.md) through HomeSM's module
kit. Its source is the tssm repository (`src/homesm.rs`, described in its
`docs/homesm-module.md`), which has releases of its own on GitHub;
[`subsystems.lock`](../../subsystems.lock) names the one a HomeSM package
carries ([CI](../development/ci.md#how-a-subsystems-release-reaches-the-lock-file)).
It works with Tailscale's control server and with a Headscale server.

It is one of the ways of [remote access](../remote-access/README.md), for
people who use a tailnet. It has no devices.

## Starting it

```text
tssm module --endpoint <socket or pipe> --data <folder> [--memory-mib <n>] [--core-tunnel <ip:port>] [--service] [--tun]
```

The core starts it when the program is installed: `tssm` next to the HomeSM
program, or the file `--tssm` or `HOMESM_TSSM` names ([running](../running.md)).
The core also tells it where the tunnel door is (`--core-tunnel`,
[module protocol](../contracts/module-protocol.md#the-tunnel-door)). The
same program is the [WireGuard VPN](wireguard.md)
when the core starts it with `--id wireguard`. Nothing runs before the
first sign-in.

## Two ways to be on the tailnet

| Started by | How | What the tailnet reaches |
|---|---|---|
| the core (the usual way, no rights) | a network stack in the module's process | HomeSM's web page at the machine's tailnet address, port 80; SSH (port 22) when the person chooses it |
| a service manager, with `CAP_NET_ADMIN` and `--tun` | a tun device, `tssm0`, with the machine's tailnet addresses | the machine itself, every service of it, and the machine reaches the tailnet's devices |

**Started by the core,** the module accepts connections on its tailnet
address and passes each to the core's tunnel door, after a PROXY protocol
line naming the tailnet address it came from
([API](../contracts/api.md#hours-and-the-home-network)): every visitor
through the door is away, over IPv4 and IPv6, so "at home only" holds for
them. For the local MCP server a tailnet's address through the door is near,
as on the home's listener: a token made in Settings works, and OAuth is not
offered ([MCP](../contracts/mcp.md#when-the-home-answers-from-away)).
It needs no right of the operating system, and it runs beside a Tailscale
installed on the same machine.

**Started by a service manager** with `--tun`, as the phones module is
([running](../running.md#options-of-the-core)), the core connects to it
(`--service-module tailscale`) and never starts it. The machine is then a
node of the tailnet as with Tailscale's own app, and its visitors reach the
core's own listener, where Tailscale's ranges (`100.64.0.0/10`,
`fd7a:115c:a1e0::/48`) count as away too. A Headscale tailnet with prefixes
of its own is judged there by those addresses: one in the home's network's
ranges counts as at home, so with such a tailnet the module is better
started by the core. It must not also run Tailscale's app, which routes
the same addresses.

## The network and its conversations

`health` lists one network of the module's own, `tailnet`, without a type:
it is not a network devices are on, and the UI shows it on Settings ›
Connection, beside the machine's cable and Wi-Fi, with the module's switch
and the conversations the network offers now; Settings › Advanced keeps its
figures and links there. Its line says the machine's name and address on
the tailnet, how many of the tailnet's devices are online and how many of
those connected use the post-quantum (hybrid) handshake, or what it waits
for: someone to sign in, an administrator's approval, the control server.
With "Classical handshake only" on, it says that this tailnet's connections
are not post-quantum; when every device reports the machine's own capability
version ([below](#what-is-post-quantum)), it says that this is the sign of a
Headscale older than 0.29.8 and to update it. Its conversations:

| Conversation | What it does |
|---|---|
| `connect` (Connect to a tailnet) | asks for the control server (Tailscale's, or a Headscale's address), the machine's name on the tailnet and an optional auth key; without a key it shows the sign-in link and its QR code, to open on a phone or computer signed in to the tailnet; ends when the machine is on the tailnet, saying its address |
| `settings` (Change what the hub offers on the tailnet) | HomeSM's web page (on by default), SSH, and "Classical handshake only" (off by default; [below](#what-is-post-quantum)); a change of the last starts the connection again |
| `logout` (Disconnect from the tailnet) | logs the machine out: the control server ends its key, and the module forgets it |

An auth key is kept only until the machine has signed in.

## What is post-quantum

A key exchange that a quantum computer could break later can be recorded
now and decrypted then. Of the module's connections:

- **TLS to the control server and to DERP servers** (Tailscale's relays)
  offers the hybrid key exchange X25519MLKEM768 first (X25519 with
  ML-KEM-768, which a quantum computer is not known to break), from rustls
  on aws-lc-rs, and the classical ones after it for a server without it.
- **The control protocol** inside that TLS (Noise with X25519) is classical,
  as in Tailscale's client.
- **The WireGuard tunnels to the tailnet's devices** use Tailscale's hybrid
  handshake (ML-KEM-768 beside X25519) with every device that has it, from
  Tailscale 1.106 on, as two of Tailscale's own devices do: the module
  announces the same capability version as Tailscale 1.106 (152). With an
  older device the tunnel is classical (Curve25519). Each side chooses the kind
  from the other's version, which the control server passes on, and a
  handshake of the other kind is not answered. The control server can turn
  the hybrid handshake off for a device (a capability it gives that device),
  and then that device's tunnels are classical, as between Tailscale's own
  devices. The card counts the connected devices that use the hybrid
  handshake; tssm's own status (its page and `GET /api/status` when it runs
  on its own) names a hybrid session `hybrid-pq`, as Tailscale's own status
  does.

**With your own Headscale:** Headscale 0.29.8 or later passes each device's
own version on, and every device reaches the module, hybrid or classical as
above. An older Headscale gives each device every other device's version as
its own. Then a device with Tailscale 1.106 or later reaches the module (both
take the other for hybrid, and the tunnel is hybrid), but a device with an
older Tailscale does not: it takes the module for as old as itself and starts
a classical handshake, which the module, taking that device for as new as
itself, does not answer. Tailscale's own devices of 1.106 and older ones have
the same trouble with each other there. Headscale 0.29.8 or later mends it.
The card says so when two or more devices are known and every one reports
the machine's own version, which is how such a Headscale shows. For a
Headscale that cannot be updated, the setting **"Classical handshake only"**
makes the module announce the version before 152 and use the classical
handshake with every device: devices older than Tailscale 1.106 reach it
again, but through such a Headscale devices of 1.106 or later then do not
(they still take the module for as new as themselves and start the hybrid
handshake), and this tailnet's connections are not post-quantum, which the
card says. It suits a tailnet whose devices are all older than 1.106.

## Data and backups

The data folder holds `tssm.toml` (the control server, the name; written by
the conversations) and `module.json` (what is offered), and in `private/`,
readable by the module's user only, `state.json` (the node's keys) and an
auth key not used yet. `backup` copies the settings and never `private/`:
restored on the same machine, the module is the same node on the tailnet; on
another, it signs in again.

## What it was verified with

- **Tailscale's own control server:** on an SMHUB, signed in with an auth
  key: HomeSM's page loaded from a Windows PC on the tailnet.
- **Headscale**, with Tailscale's own client on the other machines, in
  containers and on an SMHUB: signing in, the way in to HomeSM, visitors
  counted as away, and the post-quantum handshake.
- **Not verified:** the sign-in by link at Tailscale's own server carried
  through to its end.

## Limits

The module's own limits (peers, paths, connections passed on, queues) are in
tssm's `docs/architecture.md`. Its memory cap here is 16 MiB. Measured on a
1 GHz RISC-V board with 512 MB, an SMHUB Essential, signed in with a peer:
600 KiB of its own memory, 3.0 MiB resident in all, 0.01 s of processor
time in two idle minutes. Tailscale's own app held 89 and 94 MB resident on
two SMHUBs (30 December 2026).
