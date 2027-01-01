# The Dynamic DNS module

The module `ddns` ("Dynamic DNS") keeps one name, such as
`myhome.duckdns.org`, pointing at the home's internet address, so that the
home can be reached by its name although the internet provider changes the
address. It is one of the ways of [remote access](../remote-access/README.md).
It is a role of the HomeSM executable (`homesm module ddns`), off
until it is turned on, with a memory cap of 32 MiB, and speaks the
[module protocol](../contracts/module-protocol.md). It has no devices and
connects none: it offers `setup`, and its four conversations are on
Settings › Connection.

A name alone does not let anyone in: the router must forward a port to this
machine (IPv4), or let connections to this machine through (IPv6), and the
state says when the provider of the internet line shares one address among
its customers, where no name helps over IPv4.

## Providers

| Choice | What it asks | The request |
|---|---|---|
| DuckDNS | the name (`myhome` or `myhome.duckdns.org`), the token | `GET https://www.duckdns.org/update?domains=<name>&token=<token>&ip=<IPv4>` and `&ipv6=<IPv6>` when it is published; `OK` is accepted, `KO` refused |
| Cloudflare | the name (in a zone of the account), an API token with the rights Zone Read and DNS Edit | `https://api.cloudflare.com/client/v4`, the token as `Authorization: Bearer`: the zone found by the name's suffixes, longest first (`GET /zones?name=`), the record of the type and exact name (`GET /zones/<zone>/dns_records?type=A&name.exact=`; only a record whose name is the name counts, and a name with two records of one type is refused), its content changed (`PATCH .../dns_records/<id>` with `{"content"}` alone), or the record made when it is missing (`POST .../dns_records`, TTL 60 s, not proxied); an existing record's `proxied` is never sent, and a record that holds the address already is left as it is. A and AAAA apart |
| deSEC | the name (`myhome.dedyn.io`), the token | `GET https://update.dedyn.io/?hostname=<name>&myipv4=<IPv4>&myipv6=<IPv6>`, HTTP Basic with the name and the token; `myipv6=preserve` when IPv6 is not published, so the AAAA record stays as it is |
| No-IP | the host name, the user name, the password | `GET https://dynupdate.no-ip.com/nic/update?hostname=<name>&myip=<IPv4>[,<IPv6>]`, HTTP Basic; an answer that is none of dyndns2's is a refusal, as No-IP asks a client to stop after any error |
| Dynu | the host name, the user name, the IP update password | `GET https://api.dynu.com/nic/update?hostname=<name>&myip=<IPv4>&myipv6=<IPv6>` (`no` when IPv6 is not published), HTTP Basic |
| Another service (dyndns2) | the server's host, the host name, the user name, the password | `GET https://<server>/nic/update?hostname=<name>&myip=<IPv4>[,<IPv6>]` (dyndns2's own list, and no parameter the protocol does not have), HTTP Basic |
| Another service (an address template) | the name to show, one update address | the address with `{{ip}}` and `{{ip6}}` put in ([below](#the-address-template)) |

- **HTTPS only.** An address that begins with `http://` is refused with a
  sentence: a token over plain HTTP travels unencrypted. Certificates are
  always checked, against the machine's own root certificates
  (`homesm_modkit::https`).
- **A host field** takes a pasted `https://` and a trailing slash off and
  refuses what is not a host name: labels of letters, digits and hyphens,
  two at least, 253 characters at most, no path and no port. The server of
  another dyndns2 service may name its port as well
  (`dyndns.example.net:8443`, 1 to 65535), and settings read from their
  file are held to the same: a server the form refuses is one of
  [settings that cannot be read](#data-secrets-and-backups).
- **The client name** sent with every request is
  `HomeSM/<version> (+https://home-sm.com)`, with no e-mail address.
- **Where the secret travels:** in the address for DuckDNS (its interface
  has no other way), as HTTP Basic for deSEC, No-IP, Dynu and dyndns2, as a
  bearer token for Cloudflare, as the template places it. A request whose
  address holds a secret is described in the log and in errors by its host
  alone; no request is ever logged with its query.

### The address template

One `https://` address of at most 500 characters, without spaces, as the
provider documents its updates: `{{ip}}` stands where this home's IPv4
address goes, `{{ip6}}` where this machine's IPv6 address goes. Every
occurrence is replaced, the address percent-encoded; with no address the
placeholder is left empty and the service takes the address the request
came from. A user and password in the address (`https://user:password@host/...`,
or `https://token@host/...`) are sent as HTTP Basic, not in the address.

- **An answer is accepted** when its status is 2xx and its text does not
  begin (in any case) with `ko`, `bad`, `nohost`, `notfqdn`, `abuse`, `911`,
  `!donator`, `error` or `fail`. Three refusals in a row are a refusal only
  the person can mend ([below](#what-it-does-with-the-answer)); before the
  third, the template is tried again after the pauses of "no connection".
- **The whole address is a secret**: it is kept in `private/` alone, with
  its host and the name it was given with
  ([below](#data-secrets-and-backups)), and no form of it is in
  `settings.json` or a backup. A restore keeps this machine's own
  `private/`, and "Settings" holds no part of the address, so only
  "Set up" on this machine gives or changes it, and "Forget" deletes it.
  After a restore from another machine it is typed again.
- **What may be secret is shown as `***`** in the form, the saved address
  and one just given alike: the password of `user:password@`, the user of
  `token@`, a path segment of 12 or more letters, digits, `-` and `_` with
  both letters and digits or of 20 or more characters of any kind, the
  value of every query parameter but those that name or switch something
  (`hostname`, `host`, `domain`, `domains`, `zone`, `name`, `system`,
  `type`, `ttl`, `wildcard`, `mx`, `backmx`, `offline`, `verbose`,
  `output`, `format`, `ip`, `ipv4`, `ipv6`, `myip`, `myipv4`, `myipv6`),
  and a query item without `=` (or with `=` only at its end, as base64
  pads) of 8 or more characters. No parameter's name is taken as a sign
  that its value is not secret but these. Each `***` sent back is the value
  of the same kind (a query parameter's by its name) and the same place in
  order, of the address given before in the same conversation, else of the
  saved one, and only into an address of the same host (and port): one of
  another host is refused with "*** stands for a token or password given
  for `<host>`: for `<host>`, type the secret itself."; a `***` where there
  is none is refused with a sentence. A `***` is put back only for its own
  host and beside the user name and the other secrets it was given with: the
  host (and port) may not change, as above, nor the user of
  `user:password@`, which may not be left out either. A value in a place
  the module shows as `***` may be left out, but not changed or added: one
  typed in the clear there must be the saved one's (a `user=` beside
  `pass=***`, a token typed anew beside another kept), and none may be
  added in such a place, or the address is refused with "*** stands for a
  token or password used only with the user name and the values shown as
  *** it was given with: type the secret itself." One left out is not sent:
  the secrets put back go without it (a `pass=***` whose `user=` is left
  out goes with no `user=`, and to the same host alone). Every other part
  the module shows as it is may change beside a `***`, and the secrets stay:
  the path but for a segment that may be secret, the parameters of the list
  above and their values (the name under `hostname=`, for one), a query item
  without `=` of fewer than 8 characters, `{{ip}}` and `{{ip6}}`. The module
  cannot know which plain part is a user name at the service, so it holds
  none of them: a user name shown as it is, in the path or under one of
  those parameters, may change, and the secrets are then sent beside the new
  one. Every value shown as `***` is also taken out of a service's answer
  before any of it is shown.
- **An empty `{{ip6}}`**, while IPv6 is off or this machine has no stable
  IPv6 address, deletes the AAAA record at some services (deSEC among
  them); the form's help says so.

## The home's addresses

- **The public IPv4 address** is asked of an echo service over HTTPS, at
  most 10 s and 256 bytes: by default `https://api.ipify.org/`, a setting,
  and when that one fails, `https://ipv4.icanhazip.com/`. The answer must be
  one IPv4 address and nothing else but white space, at most 64 bytes, and
  public: not private (10/8, 172.16/12, 192.168/16), not the providers'
  shared space (100.64/10), not loopback, link-local, unspecified,
  192.0.0.0/24, multicast, 240/4 or the broadcast address; otherwise it is
  not used. ipify asks for no account and invites use without a limit;
  icanhazip, run by Cloudflare, states no terms. Neither forbids this use.
  Behind a VPN that carries all the machine's traffic (SMHUB OS's own
  WireGuard page with its allowed addresses left empty, for one), the echo
  service sees the VPN server's address, so the name would point there,
  not at the home.
  No answer from either is "no connection" ([below](#what-it-does-with-the-answer)):
  nothing is sent to the provider without an address it can be compared
  with.
- **IPv6 is off.** The setting "Also publish this machine's IPv6 address"
  turns it on; only this machine is reachable through it, not the other
  devices at home, and the router must let the connection in. The address
  is this machine's own stable global address, on Linux alone: of the
  interface of the IPv6 default route with the lowest metric
  (`/proc/net/ipv6_route`: a route to ::/0 that is up, not a reject route,
  not on `lo`), from `/proc/net/if_inet6`, of global scope and in 2000::/3
  (not Teredo's 2001::/32 nor 6to4's 2002::/16), not temporary,
  deprecated, tentative or failed, one set by hand (permanent) before the
  others, else the first in the kernel's order. After a change of the
  prefix whose old addresses the router does not deprecate, that can be
  the old address until its preferred lifetime ends. Without a default
  route there is none. On other systems no IPv6 address is published: the
  address they send from is often a temporary one (RFC 8981), which stops
  working within days, and the state says so. Without one the IPv4 address
  is sent alone, and the state says that this machine has no stable global
  IPv6 address. An AAAA record published before IPv6 is turned off stays at the
  provider as it is.

### A shared address

At start, after a saved change, on "Update now" and whenever the echo
service's address is new, the module asks the router for its outer IPv4
address: NAT-PMP (RFC 6886, opcode 0) at the default gateway's port 5351,
asked up to four times 250 ms, 500 ms, 1 s and 2 s apart, one answer of up
to 16 bytes read from the gateway alone; else UPnP IGD's
`GetExternalIPAddress` of the router's WANIPConnection or WANPPPConnection
service, found by an SSDP search that listens 2 s, at most 4 routers' descriptions read
(128 KiB each, 3 s to connect, 6 s in all), the whole question ended after
15 s. Only the router at the default gateway counts: an answer whose
description or control address is on another host (an old router used as
an access point, a mesh node, a NAS or a container host that answers as a
router, with an "outer" address of the home's own) is passed over; when
the gateway is not known, only the one router that answered, and none when
several did. It never opens or maps a port. A device at home can still
answer for the gateway's address; the verdict is a line for the person
and never stops the updates.

The question never delays an update: it runs beside the checks, one at a
time, and the provider is told as soon as the echo service's address is
known. The verdict changes the state line when the router answers, after
the update or without one.

| The router's outer address | The state says |
|---|---|
| in 100.64.0.0/10, or 192.0.0.0/29 | the internet provider shares one IPv4 address among its customers, and the name cannot make the home reachable over IPv4; with a global IPv6 address of this machine, that it is reached over IPv6, or that the IPv6 setting can make it so |
| private (10/8, 172.16/12, 192.168/16) | there is a second router in front of this one, and a connection from outside must be let in on both |
| public | nothing |
| the router does not answer | nothing: no verdict is made up |

The verdict is a part of the state line and never stops the updates.

## When it checks and when it tells the provider

- **One exact timer**, the next check of the address: every 5 minutes by
  default (the setting, 1 minute to 1 day), from the end of the check
  before. A check also comes at start, after a saved change, and on
  "Update now". Nothing polls; a check asks the echo service alone, and
  only one check runs at a time (one asked during another follows it, and
  a conversation waiting for a result gets the result of its own check).
- **This machine's clock** must be set: before 1 January 2026 nothing is
  checked, sent or recorded (a certificate could not be checked either),
  the state says "Waiting for this machine's clock to be set", and the
  clock is looked at again every minute. A pause read back from
  `state.json` is never longer, from the time it is read, than it was when
  the provider asked for it (6 hours at most), so a clock that was wrong
  when it was saved makes no pause of years; a time accepted that lies
  after now counts as 25 days old.
- **An echo service that changes its answer** between two addresses (two
  internet lines that the router balances) makes each check a change, and
  each change is told: at the default interval up to 288 updates a day.
  Such a home has no one address a name can point at; nothing dampens it.
- **The provider is told** only when the address differs from the one it
  last accepted (the IPv4 address, or the IPv6 address when one is
  published), and once every 25 days regardless; the timer is set for that
  day when it comes before the next check. "Update now" and the first
  update of a set-up tell it whatever the address. "Update now" waits for
  a pause the provider asked for; a set-up saved again with the same
  provider and name during one is saved and sends its first update when
  the pause ends.
- **What it last accepted, and when**, is kept in `state.json`, with a
  refusal or a pause it asked for: a restart sends nothing that was sent
  already, and keeps a refusal and a pause.
- **Each request** takes at most 20 s, its connection included (10 s to
  connect); an answer is read up to 4 KiB (Cloudflare's 256 KiB), and at
  most 47 characters of it are shown, with any saved secret taken out.
  Cloudflare's zone is looked for under at most 8 suffixes of the name.

### What it does with the answer

| Answer | What happens |
|---|---|
| accepted: `good`, `nochg`, DuckDNS's `OK`, deSEC's `good`, Cloudflare's `success`, a template's 2xx without a refusal word | the address and the time are kept; the state says where the name points and when it was updated |
| a refusal only the person can mend: `badauth`, `!donator`, `notfqdn`, `nohost`, `numhost`, `abuse`, `badagent`, `good 127.0.0.1`, an answer of No-IP that is none of dyndns2's, DuckDNS's `KO`, deSEC's 400 and 404, Cloudflare's other 4xx (its own reason shown), a Cloudflare name with two records of one type, HTTP 401 or 403, a template's third refusal in a row | no further call until the settings change (a saved `connect`, or `settings` saved with a change) or the person presses "Update now"; settings saved as they were leave it; the state names the cause in plain words and, as the error does, the ways that mend it, for every kind of refusal (a token, a name, an account, a template's): “Set up” takes what that provider's form asks for and the provider checks (a new token or name for DuckDNS, deSEC and Cloudflare; a new user name, password or host name for No-IP and Dynu; a new server, user name, password or host name for another dyndns2 service; a new update address for a template, whose name is only what the state shows), and “Update now” tries once more, as after it was mended at the provider. The error in the dialog of "Update now" names the dialog's “Start again” instead of "Update now", and nothing of settings, which that conversation does not save. None names "Settings", which holds none of them |
| the provider's own trouble: `dnserr`, `911`, Dynu's `servererror` and `unknown`, HTTP 5xx, an answer a dyndns2 service other than No-IP does not give | a pause of 30 minutes, with its end in the state; neither a saved change nor a restart ends it ("Update now" and a set-up with the same provider and name say when it ends), only a new provider or name |
| HTTP 429 | a pause as `Retry-After` says, between 1 minute and 6 hours, one hour when it says nothing |
| no connection, no answer in time, no echo service's answer | again after 1, 2, 5, 10, 30 and 60 minutes, then hourly; the state says the next try |
| an echo service's answer that is not one public IPv4 address (a private address, a page, an HTTP error) | nothing is sent; again after the same pauses; the state says what the service answered (40 characters at most), not "no connection" |

## Conversations

The network the module lists is `name`, without a type; its `detail` is the
state line, its `setup` the conversations that apply: `connect` alone until
a name is set up, `connect` and `forget` while its secret is missing or its
settings cannot be read ([below](#data-secrets-and-backups)), all four
otherwise. The module's steps are in English. Each answer is read as an
answer to the step the module last sent in its conversation
([module protocol](../contracts/module-protocol.md#steps)). One to the
progress step of the first update or of "Update now" (the UI's "Ask
again", or a form's fields sent again) is that same step, word for word:
nothing is saved or sent for it, and the update's result still comes
(unless the conversation made room for others, [below](#limits)). One to
a done step is that step again, and changes nothing. One to an error step
is Back when it is `{}`, and that error again, word for word, when it is
anything else; Back sends and saves nothing (below).

- **`connect`** ("Set up"): the provider, chosen from the list; its form
  (the name, and the user, the server and the token or password it needs,
  or the template); then the first update, as a progress step, and its
  result. The settings are saved before the first update, so a refusal or
  no connection throws nothing away: the result says what happened and that
  the settings are saved. Set up again with the same provider, the form is
  filled in but for the secret, which left empty keeps the saved one only
  for the same provider, host and user name (its help says "Leave it empty
  to keep the saved one.", with ", for the same user name" for No-IP and
  Dynu and ", for the same server and user name" for another dyndns2
  service). The name may change there: the secret is kept, and the record
  kept with it names the new name. Another dyndns2 server is refused with
  "The password saved here is sent only to `<host>`: give the password for
  `<host>`.", another user name with "The password saved here is used only
  with the user name it was given with: give the password for this user
  name.", another provider with "The `<token or password>` is needed.",
  and nothing is saved. An address template keeps its secrets through its
  `***` alone, for the same host and beside the same user name and
  secrets ([above](#the-address-template)). A secret that is missing is
  never kept by an empty field, whatever the form names: after a restore
  of another machine's backup the form is filled in with that machine's
  settings, and the secret is typed again. A new provider or name starts
  from nothing the provider accepted.
- **`settings`**: the check interval in minutes (1 to 1,440, which its
  hint gives), "Also publish this machine's IPv6 address", and the echo
  service's address (`https://` only). A save applies at once with a
  check; one that changes nothing leaves a refusal as it is and says so,
  with the ways that mend it.
- **`update`** ("Update now"): the provider is told the address now
  ("Telling DuckDNS where myhome.duckdns.org points."), and the result is
  shown; a refusal kept from before does not hold it back, a pause the
  provider asked for does.
- **`forget`**: after a confirmation that offers "Keep it" first, then
  "Forget it", the settings, what the provider accepted, and the secret are
  deleted: nothing of the module stays in its folder. The name stays at the
  provider as it is. "Keep it" ends with "Kept": "Nothing was changed."

**Back from an error step** goes back to a step that sends and saves
nothing by itself, never to a result that did not happen. So a `{}` that
the UI sent as "Ask again" to the progress step, and that the module reads
after the update's error went out as `setup.updated`, is read as Back from
that error, and nothing is sent or saved for it.

- **From the first update of `connect`** it goes to the provider's form the
  update came from, filled in as it was sent, with the error's text in
  place of the form's own: the form says why it is back, also to a person
  whose "Ask again" crossed the error.
- **`update`** has one step, the update itself: Back from its error is that
  error again, and the dialog's "Start again" begins a new update. Its
  error says so ("“Start again” tries again."; after a refusal "“Set up”
  takes `<what its form asks for>`, and “Start again” tries once more."),
  naming no other way to try by hand; it saves no settings and says
  nothing of them. Refused at its start ("Not set up", "Not now" while a
  pause runs, "Not updated" while its secret is missing or the settings
  cannot be read), its Back is that error again too.
- **`settings` and `forget` refused at their start** ("Not set up" and "The
  `<token or password>` is missing" for `settings`, "Nothing to forget";
  while the settings cannot be read, "The settings cannot be read" for
  `settings`) begin again with Back, which shows their first step, and
  are refused again while the cause holds.

A conversation that ended done answers any further step with the same done
step.

State lines, each of whole sentences: "Not set up. “Set up” keeps a name
pointing at this home."; "`<name>` points to `<address>` [and `<IPv6>`],
updated `<day>` `<month>`, `<time>` UTC." (the year after the month when it
is not this year's); "The provider refused the update: `<cause>`. Nothing
more is sent until you act: “Set up” takes `<what its form asks for>`, and
“Update now” tries once more." (the table above says what, for each
provider);
"`<provider>` has trouble of its own (`<code>`); the next try at `<time>`
UTC."; "No connection: `<what>`; the next try at `<time>` UTC."; "The
address service did not answer with one public IPv4 address: `<what>`; the
next try at `<time>` UTC."; "Waiting for this machine's clock to be set
before `<name>` is checked."; the five lines of a missing secret
([below](#data-secrets-and-backups)); a settings file that cannot be read,
"The saved settings cannot be read; the module's log says why. “Set up”
sets it up again." ([below](#data-secrets-and-backups)); and the
shared-address verdict after any of them. While the state is a refusal, a
pause, no connection, a missing secret or a settings file that cannot be
read, the network is `failed` and the module's health `degraded`.

Times are UTC's, "25 Nov, 00:42 UTC", never an ISO date: nothing in the
module protocol gives a module the home's time zone (not `hello`, not the
core's messages, not `setup.start`, whose `language` is a language only).
No-break spaces hold a day with its month and a time with "UTC", so that a
narrow screen breaks the line only between them.

## Data, secrets and backups

- `settings.json`: the provider, the name, the user and the server, the
  interval, IPv6, the echo address (no form of an address template).
  `state.json`: what the provider accepted and when, a refusal or a pause
  and its length. Both are in the backup.
- **Settings that cannot be read** are mended by “Set up”, which replaces
  them. They are a file that is not JSON, not of the shape the module
  writes, larger than 64 KiB, or not readable at all (a folder in its
  place among them), and a file of the right shape that the module's own
  forms would not have written: of another format, or with a name that is
  no host name (for DuckDNS, not one word before `.duckdns.org`), a server
  that is not a host name with at most a port (a provider other than
  dyndns2 has none), a user name the form refuses (a provider without one
  has none), a check interval outside 1 to 1,440 minutes, or an echo
  address that is neither the default nor an `https://` address. Until
  then nothing is checked or sent, the network is `failed`, the line is
  "The saved settings cannot be read; the module's log says why. “Set up”
  sets it up again.", and the module's log names the file and why (for a
  JSON error the line and the column, for settings the forms would not
  have written the part, such as "the name" or "the check interval"),
  never a part of what it holds. The network offers `connect` and
  `forget` alone, and the card's main button is "Set up". Its form starts
  empty, as with nothing set up, and the secret field must be filled in: a
  secret kept beside the file keeps its own record and is never used for
  an empty field, and the one given takes its place. Taken, the form
  writes new settings (beside the old file, then renamed over it; a folder
  in its place is removed first), with the interval, IPv6 and the echo
  service at their defaults, and the module runs with them. `forget`
  removes the file, or a folder in its place, with the rest.
- `private/secret.json` (the protocol's `private/`, in no backup): the token
  or password, or the template whole, and with it the record of the
  settings it was given with (format 1): the provider; the host it is sent
  to (a dyndns2 service's server; the fixed host of every other provider; a
  template's own host, with its port when it is not 443); the user name,
  for No-IP, Dynu and a dyndns2 service; and the name it updates:
  DuckDNS's name, Cloudflare's record (whose name also names its zone, the
  one of the token's account that holds it), the host name of deSEC, No-IP,
  Dynu and a dyndns2 service, and a template's name, the one part of the
  settings a template goes with. The folder is made with mode 0700 (and set
  to it when it was there with another; a file in its place is removed
  first), and every file is created with mode 0600 from its first byte,
  written beside the old one and renamed over it (a folder in its place
  removed first).
- **A secret is used only with the settings it was given for**: the same
  provider, the same host, the same user name and the same name. A restore
  keeps this machine's own `private/` whichever machine the backup came
  from, so after a restore from another machine the settings are that
  machine's and the secret, if any, this one's: two homes on one DuckDNS
  account, two zones of one Cloudflare account or two No-IP users name the
  same provider and host, and this machine's secret is never sent with the
  other's name, zone, record or user name. Every way an update starts (the
  start, the timer, a saved change, "Update now", a set-up's first update)
  and every form that would keep or put back a saved secret goes through
  this one check. A secret counts as missing when none is on this machine;
  when the one here was given for another provider or host; when it was
  given with another user name or for another name; when it has no record,
  or a record without its format number (one that names the provider and
  the host alone, or one made by hand); or when its file cannot be read
  (the module's log names the file and why, for a JSON error the line and
  the column, never a part of what it holds). A missing secret is never
  sent: no check runs, nothing goes
  to any provider, and the line says which case it is, never the secret,
  nor the other name or user name: "The `<token or password>` for `<name>`
  is not on this machine (a backup keeps no secrets): “Set up” gives it
  again."; "… is not on this machine: the one here was given for
  `<provider or server>` and is sent nowhere else. “Set up” gives it
  again."; "… is not on this machine: the one here was given for another
  name at `<provider>`, so it is sent nowhere. “Set up” gives it again."
  ("another zone or record" for Cloudflare, "another user name", or both
  joined by "and"; `<provider>` a dyndns2 service's server, and "the
  service" for a template); "… is not on this machine: the one here does
  not say which settings it was given for, so it is sent nowhere. “Set up”
  gives it again."; "… is not on this machine: the file that holds it
  cannot be read (the module's log says why), so it is sent nowhere. “Set
  up” gives it again." The network is `failed`, and it offers `connect`
  and `forget` alone: "Settings" and "Update now" cannot mend it (asked all
  the same, each says what is missing), and the card's main button is "Set
  up". `connect` asks for the secret again with the rest filled in when the
  provider is the settings' one, and keeps it with its record, in place of
  a file that could not be read; `forget` removes that file with the rest.
  A restore of a backup made while this machine held the secret it holds
  now, for the same settings (on the same machine), brings the settings that secret was given for, and the name
  goes on being kept up to date. A backup made before a later Set up with
  another provider, host, user name or name brings settings the secret
  here was not given for: it counts as missing, as after a restore from
  another machine.
- **Nothing secret** is in a log line, a state line, an error or a step: no
  token, no password, no template whole, and no request address that holds
  one.
- **What the settings may aim at.** The dyndns2 server, the template and
  the echo service are typed by a person who may change settings, and may
  name any host, an address such as `192.168.1.1` or an internal name
  included (the dyndns2 server, the template and the echo service with a
  port). What is reached is only an HTTPS server whose certificate the
  machine's own root certificates trust for that name; the module sends a
  `GET` (with the user's Basic credentials for dyndns2), reads 4 KiB or 256
  bytes, and shows at most 47 characters of it, or only an IPv4 address of
  an echo service. The echo service's address is no secret: one that carries
  a key is kept in `settings.json`, and so in the backup, as it is typed. A
  redirect is followed only to the same host. The router's answers are a
  device's at home: any device there can claim to be the gateway's, which
  changes only the verdict line.

## Limits

| What | Limit |
|---|---|
| names kept up to date | 1 |
| check interval | 1 minute to 1 day, 5 minutes by default |
| told regardless | every 25 days |
| one request to a provider | 20 s (10 s to connect); answer 4 KiB, Cloudflare's 256 KiB |
| the echo service | 10 s, 256 bytes; the address at most 64 bytes |
| the router | NAT-PMP 3.75 s in all; IGD 15 s in all; one question at a time, beside the update, never before it |
| pauses | trouble 30 min; HTTP 429 1 min to 6 h; no connection or a wrong echo answer 1, 2, 5, 10, 30, 60 min, then hourly; a pause read back at most as long as it was asked for |
| a clock not set | looked at every minute |
| a template | 500 characters, 3 refusals in a row |
| a secret, a user name | 500, 200 characters |
| open conversations | 8; a ninth makes room with those that ended, then with all that wait for no update, then with the one that has waited longest for one, whose result then never comes |
| memory | the cap is 32 MiB; set up and waiting between checks, 0.4 to 0.5 MiB of its own in the program as installed on x86-64 Linux ([below](#memory)) |

### Memory

Measured on a PC, x86-64 Linux, in containers of the end-to-end run
([below](#tests)) with its stand-in and DuckDNS set up: the module's own
memory (`RssAnon` of its `/proc/<pid>/status`), read 15 s and 30 s after
each step (switched on, Set up with its first update, five "Update now"
in a row, a restart). Two series of each program; in each, one home
trusts the test authority's certificate alone, one trusts it beside the
148 root certificates of the builder image's `ca-certificates`, as a
machine's own are read.

| The program | Not set up | Set up, waiting between checks, after five rounds (1 root certificate; 149) |
|---|---|---|
| as installed: `release`, `x86_64-unknown-linux-musl`, linked statically | 332–340 KiB (5.6 MiB resident) | 400–412 KiB; 404–440 KiB (8.4–8.6 MiB resident) |
| `dev-fast`, the same target | 376 KiB | 432–448 KiB; 440–476 KiB |
| `dev-fast` for the builder's own target, `x86_64-unknown-linux-gnu`, linked dynamically | 2,512–2,516 KiB | 2,620–2,696 KiB; 2,800–2,996 KiB |

Over many rounds the program as installed rises a little more and then
stays where it is; what rises is the allocator's mapped memory (`smaps`:
308–316 KiB of anonymous mappings after Set up, 368–372 KiB from 150 rounds
on), not the heap. In two more series, of 600 "Update now" in a row each,
read after every 50: with 1 root certificate 340 KiB not set up, 412 KiB
after Set up, 444 after 50 rounds, 464 after 100, then 472 KiB from 150
rounds to 600; with 149, 336 KiB, 416, 456, 464, then 468–472 KiB from 150
rounds to 600 (8.5 MiB resident). After the last round both held 456 KiB
once the runtime's thread for blocking work had ended. Set up, the program
as installed holds 70 to 100 KiB more than not set up after five rounds
and about 130 KiB more from 150 rounds on: its settings, the secret and its
record, what the provider accepted, the state line, the conversations that
ended (8 at most), and the deeper stack a round leaves touched (about 20
KiB). The HTTPS client, with the root certificates it reads from the
machine, is made for each round and dropped at its end, with everything the
round read: nothing of a round is kept for the next. In the two series of
600, an "Update now" through the core's API took 25 to 34 ms in the middle
of each 50, and 72 ms at most. Between rounds the module waits on its one
timer, and nothing polls: over a whole check interval after the 600 rounds
(330 s) its threads ran in four and five seconds: when the runtime's thread
for blocking work ended, about 10 s after the last round; once about 110 s
after it, and in one series once more a second before the check, where the
runtime's timer moves a deadline that far off to a finer slot as it nears;
and for the check itself, 5 minutes after the last round. The program built
for the builder's own target is linked dynamically against glibc: 2,156 KiB
of its `RssAnon` are pages of the program that the dynamic loader writes
while it relocates it, the same in every state, and glibc's allocator keeps
what reading the root certificates freed (its heap 300–472 KiB with 149 of
them after five rounds, growing by less with each round, from about 65 KiB
to about 10 KiB, and 300 KiB again after a restart).

The package for x86-64 Linux holds the statically linked program
(`packaging/dist.sh`), which is not position-independent (`readelf`: an
`EXEC` file, no relative relocations): its `.data.rel.ro`, about 660 KiB,
stays pages of the file. The SMHUB's program (riscv64gc-unknown-linux-musl,
`release`) is linked statically and position-independent (`static-pie`):
at start it applies some 41,000 relative relocations, nearly all to its
`.data.rel.ro`, about 680 KiB, which makes those pages its own. On an
SMHUB the module switched on but not set up holds 1.0 MiB of its own
(7.0 MiB resident), about 0.7 MiB more than the x86-64 program; how much
of that the relocated pages are is not measured there, nor the module
set up.

## What it was verified with

- **Stand-ins for every provider** and for the services that tell a home's
  public address ([tests](#tests)).
- **Not verified:** an account at a real provider.

## Tests

Tested by its unit tests against stand-ins of every provider's interface
on this machine, and end to end by `sh tools/ddns-run/run.sh up`, `test` and
`down`: the real core starts the real module in a container, the
conversations go through the core's API, and a stand-in answers under the
echo services', DuckDNS's and Cloudflare's own host names on a Docker
network that reaches nothing else, with a certificate of a test authority
the module trusts through `SSL_CERT_FILE`. Among its proofs a backup made
while DuckDNS was set up is restored through the core's API while the
machine's `private/` holds a token given for Cloudflare, as after a restore
from another machine: DuckDNS is not told, no request carries the
Cloudflare token, the line names the case, and Set up and Forget alone are
offered until Set up takes DuckDNS's token. Then a settings file the
module cannot read is put in place of DuckDNS's: its line says so, neither
a step nor the log quotes the file, Set up and Forget alone are offered and
nothing is sent, and Set up writes new settings in its place, with which
DuckDNS is told. Folders put in the places of `settings.json` and
`state.json` are the same case: Set up writes the files in their places.
Then a backup made while DuckDNS kept `otherhome.duckdns.org` is restored
after Set up gave the same token for `myhome.duckdns.org`, as a backup of a
second home on the same DuckDNS account: the line says the token here was
given for another name, Set up and Forget alone are offered, an empty
token field keeps nothing, and DuckDNS is not told and no request carries
the token until Set up takes it again. Then an address template whose
password is in `user:password@`, and one whose user name and password are
query values, each told to the DuckDNS stand-in, are set up again with
another user name beside the `***`: refused, nothing saved and nothing
sent, while the same user name with the `***` keeps the password, and no
request ever carries it with the other user name. Forget, with the
folders there again, leaves the module's folder empty. The memory the run
reports is that of the
`dev-fast` program it builds for the builder's own target
([above](#memory)). The unit tests also restore settings of the same
provider with another name, a Cloudflare name in another zone and another
record of the same zone, and No-IP settings with another user name,
another host name and both, beside this machine's secret: none reaches the
stand-in, and the line says which part differs; restored with the settings
it was given with, it is sent. They also answer each conversation's steps
with what those steps do not ask for: `{}`, a form's fields and a choice
sent to a progress, done or error step, and a `{}` read after the
update's error went out, as an "Ask again" that crossed it. None saves
anything or tells the provider, and a conversation that waits for its
update keeps its place while eight more begin.
