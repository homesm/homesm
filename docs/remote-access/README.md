# Remote access

A home works in full without any of this. HomeSM lets nobody in from outside
until an administrator turns on one of the ways below, and each of them can
be turned off again at any time.

## Which way fits

| Way | Simplicity | It fits when | You need | Router |
|---|---|---|---|---|
| [Tailscale](#tailscale) | 2 | you want a private network for your own devices | a Tailscale account, or a Headscale server; the app on each device | no change |
| [WireGuard](#wireguard) | 4 | you run a WireGuard server | the server; the app on each device | no change |
| [A VPN you already have](#a-vpn-you-already-have) | 1 | your phone already reaches your home network | nothing more | no change |
| [Dynamic DNS](#dynamic-dns) | 5 | you want a name of your own, in any browser | a DNS service; a reverse proxy with a certificate | one open port |
| [HomeSM Remote Link](#homesm-remote-link) | 1 | you want to set up nothing yourself | an account; it is paid, and for testing now | no change |

**Simplicity** is meant for someone who is not technical: 1 is the simplest,
5 the hardest.

If you are not sure, start with Tailscale: it opens nothing on the router,
and only devices you signed in yourself can reach the home.

## Before you open the way in

- **People sign in as at home,** with their own user name and password. No
  way in replaces that.
- **Turn on the second step** for everyone who uses the home from outside:
  **Settings › Signing in**, each person for themselves
  ([running](../running.md)).
- **Limit who may come in from away.** A person's rights can be limited to
  the home's network. HomeSM counts everyone who comes through Tailscale, the
  WireGuard VPN of HomeSM or Remote Link as away, so such a person is
  refused there. Someone who comes through a VPN of your router, or through
  a reverse proxy in the home, has an address of the home's network and
  counts as at home ([API](../contracts/api.md#hours-and-the-home-network)).
  With the reverse proxy on HomeSM's own machine, **Settings › Connection ›
  Behind another web server** tells the two apart
  ([running](../running.md#behind-a-web-server)).
- **Keep HomeSM up to date** ([updates](../running.md#updates-of-homesm)).

## Tailscale

HomeSM has a Tailscale client of its own, so no Tailscale app runs on the
hub.

1. Open **Settings › Connection**, turn on Tailscale and choose **Connect to
   a tailnet**.
2. Keep Tailscale's control server, or give the address of your Headscale
   server. Give the machine a name.
3. Give an auth key made in the tailnet's admin console. Or leave it empty:
   HomeSM shows a link and its QR code. Open it on a phone or computer that
   is signed in to the tailnet, and approve the machine there.
4. HomeSM then says its address on the tailnet. `http://<that address>/`
   opens it from every device of the tailnet, as the tailnet's access rules
   allow.

**Change what the hub offers on the tailnet** turns HomeSM's page off or SSH
on. **Disconnect from the tailnet** signs the machine out. On a Linux machine
without Tailscale's own app, the unit `homesm-tailscale.service` puts the
whole machine on the tailnet instead
([two ways to be on the tailnet](../modules/tailscale.md#two-ways-to-be-on-the-tailnet)).

More: [the Tailscale module](../modules/tailscale.md).

## WireGuard

HomeSM connects to a WireGuard server of your own and keeps the connection
open. Every device on that server then opens HomeSM at its address in the
tunnel.

1. Add a new peer for HomeSM on your server.
2. Open **Settings › Connection › WireGuard VPN › Set up**.
3. Paste the configuration the server made for the peer, or let HomeSM make
   its own key and type in the server's details.
4. When the server answers, HomeSM says the address to open.

More: [the WireGuard VPN module](../modules/wireguard.md).

## A VPN you already have

Many routers have a VPN server. HomeSM answers on the home network, so a
phone that reaches the home network through such a VPN opens HomeSM at the
same address as at home. Nothing is set up in HomeSM.

## Dynamic DNS

A home's internet address changes. Dynamic DNS keeps one name, such as
`myhome.duckdns.org`, pointing at it. HomeSM knows DuckDNS, Cloudflare,
deSEC, No-IP and Dynu, and most other services.

1. Make a name at the service, and note its token or password.
2. Open **Settings › Connection › Dynamic DNS**, turn it on and set it up.
3. Put a reverse proxy with a certificate in front of HomeSM (Caddy, nginx or
   Traefik, for example), and forward port 443 of the router to the proxy.
4. With the proxy on HomeSM's own machine, turn on **Settings › Connection ›
   Behind another web server**, so that HomeSM knows who is away
   ([running](../running.md#behind-a-web-server)).

**Never forward a port to HomeSM itself.** HomeSM serves its page without
encryption on the home network, so passwords would cross the internet in
clear. And with a port open, anyone on the internet can reach the sign-in
page: use this way only if you look after the proxy and its updates.

Some providers share one internet address among many customers. A name does
not help there over IPv4, and HomeSM says so.

More: [the Dynamic DNS module](../modules/ddns.md).

## HomeSM Remote Link

A service that gives the home its own address on the internet, with nothing
to set up yourself. It cannot read what passes between you and your home. It
is paid for each home, for testing now and not open to everyone yet. No other
way in depends on it, and nothing in the home does.

More: [HomeSM Remote Link](remote-link.md).
