# The WireGuard VPN module

The module `wireguard` ("WireGuard VPN") connects HomeSM to a WireGuard
server of your own, so that the devices connected to that server (a phone,
a laptop, another site) open HomeSM from anywhere, at its address in the
tunnel. HomeSM reaches out to the server and keeps the tunnel open, so
nothing has to be opened on the home's router. It talks to one server.

It is one of the ways of [remote access](../remote-access/README.md), for
people who run a WireGuard server. It has no devices.

## What it needs

- **A WireGuard server of one's own**, reachable from the internet: the
  WireGuard server many routers have, one on a machine the person rents or
  runs, or any other that hands out a configuration for a new peer. The
  machine is one peer of it.
- **The server's details**: either the configuration the server makes for a
  new peer (the text of its `.conf` file), or the server's public key, its
  endpoint (a host name or address with its UDP port), and the tunnel
  address the server gives this machine.
- Nothing on the machine itself: no right of the operating system, no
  network device, no kernel module. The tunnel runs inside the module, beside
  any VPN the machine already has.

The module is off until it is turned on in **Settings › Connection**; it
needs the program `tssm` installed beside HomeSM ([running](../running.md)).
Turned off, it runs nothing.

## Setting it up

**Settings › Connection › WireGuard VPN › Set up** asks how:

1. **"I have a configuration from my server."** Make a new peer on the
   server, and paste the text of the configuration file it gives into the
   field (several lines, at most 4,096 characters). The module takes the
   private key, the addresses (one IPv4 address with its prefix, and an IPv6
   one when the server gives one), the server's public key, its pre-shared
   key, its allowed addresses, its endpoint and the keepalive. It never runs
   anything: `PostUp`, `PreUp`, `PostDown` and `PreDown` are ignored, and so
   are `DNS`, `MTU`, `Table`, `FwMark`, `ListenPort` and `SaveConfig`; the
   result names each line it ignored by its key and each value it changed (a
   keepalive outside 5 to 60 s becomes the nearer end, and `0` or `off`
   becomes 25 s). A configuration without a keepalive gets 25 s, without a
   note. A configuration with more than one server, without an endpoint, or
   for another protocol (AmneziaWG) is refused with an error that says
   why, and so is one that arrives on one line, its line ends lost on the
   way; Back gives the field again, empty.
2. **"Make a key on this machine."** The module makes a key pair here and
   shows the public key to copy. Add it to the server as a new peer and give
   that peer a tunnel address there; then type in the tunnel address (IPv4
   with its prefix; `/24` when none is typed; an IPv6 one optional), the
   server's public key, its endpoint (port 51820 when none is given), a
   pre-shared key if the server set one, and the keepalive (5 to 60 s, 25 by
   default). The private key never leaves the machine.

   The form can also make the pre-shared key: with **"Make a pre-shared key
   here"** on (it starts on) and none typed in, the module makes one, 32
   random bytes, and shows it once, in the next step's text, to copy into
   this machine's peer on the server (`PresharedKey` in a configuration
   file). It is kept, as a typed-in one is, only on **"It is on the server:
   connect"**; **"Make another pre-shared key"** makes and shows a new one,
   and **"Back to the server's details"** keeps nothing. Asked again, the step
   no longer shows the key. A pre-shared key typed in is used instead. Without settings,
   the key shown is the one the machine has (its public key may be at the
   server already), and a machine without one keeps the new key at once, so
   that its public key may go to the server before the form is filled in.
   Over settings it keeps, or a key that cannot be read, the key shown is
   new, and it is kept, named in the settings and the tunnel started with
   it only once the form is taken, also when no key was kept: leaving the
   form half way changes nothing, and settings restored from another
   machine run with no key until then. Setting up again this way keeps who
   may reach HomeSM (see the settings below), and the form says so.

Then the conversation waits up to 20 s for the server's first answer. When
it comes, it says the address to open, `http://<tunnel address>`. When it
does not, the settings are kept, the module keeps trying, and the step names
the usual causes: the server does not know this machine's public key; the
endpoint or its port is wrong, or a firewall in front of the server closes
that port; a pre-shared key is set on one side only. When the settings are
forgotten or set up again in another window meanwhile, the waiting
conversation says so instead.

## What a visitor reaches

A device connected to the same WireGuard server opens HomeSM's web page at
the machine's tunnel address, port 80, over IPv4, and over IPv6 when the
configuration gives an IPv6 address; the machine answers ping there. Nothing
else: no other port, no other device of the home, no connection outward, no
route through the hub. A packet from the tunnel is taken only when its
source is among the server's allowed addresses (every address when the
configuration names none).

The module passes each visitor to HomeSM with the visitor's address in the
tunnel, through a door of HomeSM's that is only for visitors from a tunnel
([API](../contracts/api.md#hours-and-the-home-network)). **Such a visitor
is away from home**, whatever the address: a person limited to the home
network cannot sign in through the tunnel, the UI does not take them for
being at home, and failed sign-ins through the tunnel are counted for the
visitor apart from the home's network. The page is plain HTTP inside the
encrypted tunnel.

## The state and the conversations

**Settings › Connection** shows the WireGuard VPN with its switch, a line
that says what the tunnel does, and the conversations that apply now:

| State | The line says |
|---|---|
| stopped | not set up, and what to do; this machine's key kept without settings (a key made here before its form was taken), and that "Set up" finishes the set-up; not connected while the settings and keys are all there but the tunnel does not run, and that "Change the settings" starts it again |
| starting | waiting for this machine's clock to be set; connecting to the server, for the first minute without an answer |
| running | connected to the server, and the address HomeSM answers at; when the server answers from another address than its endpoint gives (after the endpoint was changed to one that never answers, the server can still connect from the old one), that address, with the endpoint as set |
| failed | how long the server has not answered (a minute or more: minutes, hours, days), with the usual causes when it never answered, and when it answered before, that it may have been set up again: its public key may have changed, and it may no longer know this machine's public key; the server's name gives no address; while a key the settings need is missing ([below](#data-and-backups)), which key, and that "Set up" sets it up again; a tunnel that cannot run: it cannot start, and why; it stopped, or the saved settings cannot be used, and that the module's log says why; the saved settings or a key cannot be read, that the module's log says why, and that "Set up" sets it up again |

While the tunnel is set up without a pre-shared key, the line of a tunnel
that connects or is connected ends with one more sentence, as advice and not
as a failure: "No pre-shared key: a recording of this tunnel could be
decrypted once the key exchange is broken." A pre-shared key is WireGuard's
own protection against traffic that is recorded now and decrypted later,
once a quantum computer can break the key exchange (Curve25519): it is mixed
into every handshake, so a recording cannot be decrypted without it. It
protects a recording only if the pre-shared key itself was never recorded: a
key made here goes to the person through HomeSM's own page (plain HTTP on the
home network, or through whatever connection the page is open on) and from
there by hand to the server, so it is best made and carried where nothing
records that traffic. A failed line keeps its own words.

Once the line says that the server has not answered, the WireGuard VPN is
failed (shown as not working), whether the server answered before or never;
the next answer makes it running again. The line changes only when its
words do: it carries no running time while connected. The time the server
has not answered is counted to the nearest second and said in whole minutes,
hours or days: a line that turns when the server has not answered for 3
minutes says 3 minutes, and it is renewed when the count reaches the next
minute (or hour, or day), so each minute is said once, none skipped. A
machine so busy that a renewal comes a second and a half late or more says
the time as it is then.

| Conversation | What it does |
|---|---|
| Set up | the two ways above; ends when the server answered, or says why it has not yet. A configuration or a value that cannot be used is refused with an error that says why ("This configuration cannot be used", "These details cannot be used"); Back gives the form again, the pasted text and the pre-shared key empty, the other values as typed |
| Change the settings | offered once there are settings that can be read and every key they need, so not while a key is missing or the settings cannot be read ([below](#data-and-backups)): the tunnel addresses, the server's public key, its endpoint, who may reach HomeSM through the tunnel (the server's allowed addresses), the keepalive; this machine's private key and the pre-shared key empty, kept when left empty, replaced when typed. An empty pre-shared key is kept only while the server's public key stays the same: with another, the form asks for that server's pre-shared key or "No pre-shared key". "No pre-shared key" removes the pre-shared key when none is typed; it starts on when there is none, and a pre-shared key typed in is used whatever it says. **"Make a new pre-shared key here"** (off at first) adds one to a tunnel that runs, without setting it up again: with none typed in, the module makes one and shows it once, as the set-up by hand does; **"It is on the server: apply the settings"** takes it with the settings, this machine's private key kept, and **"Back to the settings"** takes nothing. Changes apply at once (a new key or a new endpoint connects again, and the line starts again from it); settings the form or the tunnel cannot use change nothing and are refused with an error that says why ("These settings cannot be used"), whose Back gives the form again with the values as typed and the keys empty |
| Show this machine's public key | offered while this machine has a key, no key is missing and the settings can be read, so not while one is missing or they cannot be read ([below](#data-and-backups)): the key, to copy, with the words "Add it as a peer on your WireGuard server" |
| Forget the settings and keys | asks first, "Keep them" before "Forget them"; ends the tunnel and deletes the keys and the settings |

No key is ever shown again once it is given, and none goes into the module's
log or its line. A pre-shared key made here is shown once, before it is kept,
in a step's text and not as a text to copy, which is only for values that
are not secret. When the settings cannot be written (a full disk), the
conversation says which of two things happened: nothing was changed, and the
tunnel goes on as before; or only a part was saved, and the settings must be
saved again, since until then the stored settings mix old and new values.

## Data and backups

The data folder holds `wireguard.json` (the tunnel addresses, the server's
public key, its endpoint, the allowed addresses, the keepalive, whether a
pre-shared key belongs to them, and the public key of this machine's
private key they were made with) and, in `private/`, this machine's private
key and the pre-shared key, kept with the public key of the server it was
given for, each in a file readable by the module's user only. `private/`
is in no backup ([module protocol](../contracts/module-protocol.md)), and a
restore keeps this machine's own `private/` whichever machine the backup
came from, so the settings and the keys can come from two machines, or
from two set-ups of this one.

**A key is used only with the settings it was given for.** The settings
name the private key they were made with: a configuration's `PrivateKey`,
a key made here once its form is taken, a private key typed in Change the
settings. The pre-shared key is used only with settings that name the
server it was given for. A key counts as missing when:

- this machine has no private key (keys are in no backup);
- the private key here is not the one the settings were made with, as
  after a restore from another machine;
- the settings do not say which key they were made with;
- the settings name a pre-shared key and none is on this machine;
- the pre-shared key here was given for another server than the one the
  settings name, or names none;
- a key cannot be read.

A missing key is never used: no tunnel is started and no handshake sent,
the WireGuard VPN is failed, and its line says which key is missing and
that "Set up" sets it up again. While a key is missing the module offers
Set up and Forget only: Change the settings and Show this machine's public
key cannot mend it and are not offered, so Set up is the card's main
button. Set up mends every case. Saved settings that cannot be read are
mended the same way: while they cannot be read the module offers Set up
and Forget only, whether a key is kept or not, Set up replaces them, and
Forget removes them with the keys. Pasting the server's configuration gives
every key again, the pre-shared key with them when the server has one.
"Make a key on this machine" makes a new key for the settings kept, takes
the pre-shared key in its form or makes one, and keeps the key, names it in the
settings and starts the tunnel only once its form is taken, also when no
key was kept. A restore of a backup made while this machine held the keys
it holds now (on the same machine)
brings settings those keys were given for, and the tunnel comes back; a
backup made before a key was made here again, or before a pre-shared key
was given here for another server, brings settings that key was not given
for, which counts as missing.

## What is not built

The machine as a WireGuard server; more than one server; reaching other
devices of the home through the tunnel; sending the machine's own traffic
through the tunnel (a default route); the tunnel's DNS; scanning a
configuration's QR code; a watchdog that pings through the tunnel.

## Limits

One server. The configuration text: 4,096 characters. The keepalive: 5 to
60 s, always on (the home must stay reachable through its router; at most
60 s, so that an idle, healthy tunnel always shows as connected). The
tunnel's packets: 1,280 bytes (safe on every path; an `MTU` line is
ignored). At most 32 visitors' connections at once, 16 KiB of buffer each
way; the connections a browser opens at the same moment are each taken while
places are free. A connection that brings nothing within 20 s is ended.
HomeSM closes one whose request's head (its first line and headers) has not
arrived whole within 30 s, and gives up a request whose body sends nothing
for 30 s at a time; a body that keeps coming is read however slowly it
comes. Once HomeSM has ended a connection, the visitor has 60 s to close
its side too; then the connection is cut. While the module holds answers
for a visitor, the connection is cut once the visitor has taken none of them
for 60 s (taking is acknowledging some, or making room for them again) and
sent something in that time (an answer to the module's checks of its full
window, for example). A visitor that sends nothing at all in those 60 s (the
tunnel down for a while, a phone changing networks) is not cut then: its
connection ends 120 s after its last packet, or is cut at its next packet
unless that one takes some. So a connection that stays silent keeps its place for
20 s at most; one that sends its request's head slowly, or keeps its side
open after an answer, for 90 s at most (HomeSM's 30 s, then the 60 s to
close); one that stops reading its answers and keeps answering, for 60 s
after the last it took; and one whose request's body keeps coming keeps its
place while it comes.
A device connected to the same server can so keep every place taken, as it
can by connecting again and again: the server's devices are your own. The server's
allowed addresses: 64. The endpoint's name: up to 8 addresses,
tried in turn, looked up again when the server stops answering. No
handshake is sent while this machine's clock is before 1 January 2026. Its
memory cap is 16 MiB: at the cap an allocation fails, the module ends and
the core starts it again. Measured on a PC (x86-64, the module build,
connected and idle): 420 KiB of its own memory (`RssAnon`), 3.5 MiB
resident in all, 1.1 MiB of data; with 40 visitors at once, 848 KiB of its
own, 3.9 MiB resident and 2.4 MiB of data. Measured on an SMHUB (riscv64,
the module build, 25 November 2026): switched on but not set up, 420 KiB of
its own and 2.8 MiB resident; connected and idle, 484 KiB of its own and
2.9 MiB resident; after 20 page visits through the tunnel, 488 KiB of its
own and 2.9 MiB resident. Switched off, it runs no process at all.

## What it was verified with

- **The Linux kernel's own WireGuard** as the server, in containers, with
  HomeSM's core and module: a pasted configuration, a key made here, IPv4
  and IPv6, a pre-shared key, a server that stops and moves, and visitors
  counted as away.
- **Not verified:** a router or a VPN provider as the server.

## For developers

The module is tssm's second module: the program of the
[Tailscale module](tailscale.md) (`tssm`, built with the feature
`homesm-module`), which runs the client in its own process and speaks the
[module protocol](../contracts/module-protocol.md) through HomeSM's module
kit. Its source is the tssm repository (`src/wgmodule.rs` and the plain
WireGuard kind, described in its `docs/homesm-module.md` and
`docs/architecture.md`, with the module's other limits).

```text
tssm module --endpoint <socket or pipe> --data <folder> --memory-mib 16 --id wireguard --core-tunnel <ip:port>
```

The core starts it when the program is installed (`tssm` next to the HomeSM
program, or the file `--tssm` or `HOMESM_TSSM` names, [running](../running.md))
and the module is turned on. The core names its id (`--id`) and tells it
where the tunnel door is (`--core-tunnel`,
[module protocol](../contracts/module-protocol.md#the-tunnel-door)). A tssm
too old to know `--id` answers as the Tailscale module, and the core refuses
it as older than this HomeSM. `health` lists one network of the module's
own, `tunnel`, without a type (it is not a network devices are on), whose
`detail` is the state line; the conversations' ids are `connect`,
`settings`, `key` and `forget`.

WireGuard is a registered trademark of Jason A. Donenfeld.
