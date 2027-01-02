# The API

The interface of a HomeSM core for its web UI, for tools with a token, and
for other systems. It is described in one file,
[`contracts/api/openapi.yaml`](../../contracts/api/openapi.yaml) (OpenAPI 3.1),
which is the source of truth: the core's answers are tested against it, and
the UI's TypeScript types are generated from it. A change to the API starts
with a change to that file.

## Conventions

- **Resources and actions.** `GET` reads a resource; `PATCH` changes its
  settings; `PUT` replaces a whole document (a rule, a routine, a scene);
  `POST .../<action>` runs a command. No `GET` changes anything.
- **All or nothing.** A change is validated as a whole first. On an error
  nothing is applied, and the answer names the place as a JSON Pointer.
- **One error shape** with a stable `code`; the UI shows its own translated
  text for each code. A rule that fails its check answers `422` with every
  problem, each with its place in the document. A JSON body is refused in
  that shape, a required one and one that may be left out (a webhook's,
  running a rule, routine or scene, stopping runs, opening a pairing
  window) alike: `400 bad_request` when it is not JSON (a `Content-Type`
  other than `application/json`, or text that is not JSON), `413
  too_large` when it is larger than its route takes (as bounded bodies below say),
  `422 invalid` when it is JSON of another shape than the request takes,
  `408 body_stopped` when nothing more of it arrived for 30 s (as the
  body's time below says). A body that may be left out is
  left out by sending no `Content-Type`.
- **Canonical values.** Instants are UTC RFC 3339 strings; durations are ISO
  8601; device values are in the catalogue's units. Formatting for a person's
  language, region and units is the UI's job; what the core writes for a
  person itself, it writes as they read
  ([Language and region](#language-and-region)).
- **One rule for the language of a text the core makes for the person who
  asks** (a module's set-up conversation, a reconnect conversation, a list
  written out or brought in as text): the first tag of the request's
  `Accept-Language`, in the order it is written and with its q-values not
  read, that means [a language HomeSM is shown in](#languages), as HomeSM
  names it (`de-AT` is `de`); else the person's own (`Region.language`);
  else none, and then each says what it falls back to
  (English for a conversation, the home's language for a list). The app
  sends the language it is shown in on every call, so such a text is in
  the language the app is shown in.
- <a id="languages"></a>**Languages are named by their BCP 47 tags,** the
  shortest that says enough: `en`, `bg`, `cs`, `da`, `de`, `el`, `es`, `et`,
  `fi`, `fr`, `hr`, `hu`, `it`, `ja`, `ko`, `lt`, `lv`, `nb`, `nl`, `pl`,
  `pt`, `ro`, `sk`, `sl`, `sr-Latn`, `sv`, `th`, `uk`, `zh-Hans`, which are
  those HomeSM is shown in (`System.languages`). A tag means the one it
  names, in any case, else the one of its first part (`de-AT` is `de`);
  `no` and `nn` mean
  `nb`; Serbian (`sr`) means `sr-Latn` and Chinese (`zh`) `zh-Hans`, in any
  country and script. Any other tag means none, and then the text is
  English. A field `language` takes any tag and keeps it as HomeSM names it.
- **Secrets are write-only.** A `GET` says whether one is set, never what it
  is.
- **Long work** answers `202` with an operation; its progress and outcome
  arrive on the event connection.
- **Ids are made by the core** (`d_` devices, `p_` places, `u_` people, `g_`
  groups of people, `t_` tokens, `op_` operations, `w_` webhooks, `i_` items of a list,
  `cv_` conversations, `m_` messages and `cp_` pictures of
  [chat](#chat-kept-in-homesm)). A path carries only such ids; anything from outside is a query parameter.
- **Bounded lists.** Activity and history are read in pages; a series is at
  most 10,000 points; a page of activity at most 500 entries.
- **Bounded bodies.** A request's body is at most 1 MiB; a larger one is
  refused `413 too_large`. What anyone may send before any sign-in is at
  most 16 KiB (`/session/sign-in`, `/system/setup`, `/homes/join`,
  `/invitations/accept`). A route that names a limit of its own says so
  with it: less (a webhook, 64 KiB; a person's picture; a picture of chat,
  536 KiB, read as a stream), or more for a file it reads as a stream (a
  backup or a package brought in).
- **Bounded connections.** Each listener (the home's own and [the tunnel
  door](#hours-and-the-home-network)) serves 256 connections at once,
  event connections not counted. Those beyond wait until one ends, up to
  64 with the listener and the others with the system; none is refused.
- **Every change can be undone.** A change to the home's configuration is
  kept as a version in the record of changes (`c_` ids); the answer to the
  request that made it names it in the header `X-Change: c_412`.
- **A request's head is at most 64 KiB**, its request line and headers;
  past it the server answers `431` and closes the connection.
- **A request's head within 30 s.** On both listeners (the home's own and
  [the tunnel door](#hours-and-the-home-network)) a request's line and
  headers must be whole 30 s after the server took the connection (not
  after the connection's first byte), and on a kept-alive connection 30 s
  after the previous answer was flushed (handed whole to the system to
  send); otherwise the connection is closed without an answer. A browser
  sends its request again on a new connection when a kept-alive connection
  it reused was closed before any answer came; on a first connection it
  shows an empty answer. Sending again is safe: nothing was done with a
  head that never arrived whole. The time is the whole head's, not each
  byte's, and a connection that sends nothing is closed when it is up too.
  The server takes a connection at once; one from this machine once its
  first bytes show whether it begins with a PROXY line (after the line when
  it does, after 5 s when nothing comes), and one through the door after
  its PROXY line. The time does not run while a request's body comes or its
  answer goes, nor on an event connection once it is open.
- **A request's body may not pause for 30 s.** On both listeners and
  through Remote Link a request whose body sends nothing for 30 s while the
  server waits for it is given up: it is answered `408` with the code
  `body_stopped`, never as a request that was not understood, and its
  connection is closed after the answer. The [MCP endpoint](mcp.md)
  answers it `408` in JSON-RPC; OAuth's addresses answer it as their RFCs
  answer a request they cannot take, `400` with `invalid_request` and a
  description that says the body stopped arriving
  ([MCP](mcp.md#codes-and-tokens)). A client sends the request again; the
  UI says that nothing more of the upload, or of the request, arrived for
  half a minute. The time is each pause's, not the whole body's, and runs
  only while the server waits for the body: a body that keeps coming,
  however slowly, is read to its end within its size limit (1 MiB for
  JSON, 64 KiB for the MCP endpoint, 536 KiB for a picture of
  [chat](#chat-kept-in-homesm), 2 GiB for a package to bring in, what the
  disk has room for with a backup), and with `Expect: 100-continue` the time starts when the server
  sends its `100`.
  What a request given up began is not kept half-written: an upload's
  partial file is removed. An event connection once open is not affected.
- **When HomeSM stops**, its listeners (the
  home's own and [the tunnel door](#hours-and-the-home-network)) take no
  new connection and answer the requests on their way. One deadline holds
  for both: a request still open 5 s after the stop was asked (headers or
  a body that never finish, an answer nobody reads) is cut off, and the
  core goes on to stop its modules and save the home. A request cut off
  gets no answer and may be partly carried out, as when its connection
  breaks: a client asks again, or reads what is there, once HomeSM is
  back. Event connections
  are closed at once ([below](#the-event-connection)).
- **Not for search engines.** Every answer to a request carries the header
  `X-Robots-Tag: noindex, nofollow, noarchive, nosnippet, noimageindex`
  ([below](#search-engines)).

## Signing in and rights

- A browser signs in with a user name and password, and a second step if the
  person has set one, and gets a session cookie: `HttpOnly`, `Secure`,
  `SameSite=Strict`. Requests that change something also carry the
  `X-Requested-With` header, which a page from another site cannot send.
- A tool uses a token (`Authorization: Bearer`), created by a person with
  rights no wider than their own, and shown once. A tool's token makes no
  other credential, whatever its rights: `403` for a token, an assistant's
  connection, a calendar app password or feed, a code or an invitation, the
  second step, and a user name or a password in `POST /people` or `PATCH
  /people/{id}`. Those are made from a signed-in browser.
- A phone with the HomeSM app paired to the home ([below](#phones-with-the-app))
  uses the app's link ([app's link](app-link.md)): a request that arrives on
  a completed link is the phone's, a token of kind `phone` with its
  person's rights, with no cookie and no sign-in; no cookie or bearer token
  is read on a link, and no bearer token or cookie finds a phone's token.
  `GET /session` says `linked: true` there.
- An AI assistant uses a connection of its own, a token of kind
  `ai_assistant` that reads, or reads and controls, with its person's rights:
  made in Settings and shown once, or made by the assistant from away, with
  OAuth on the home's own page ([below](#ai-assistants)). It is accepted only
  by the MCP server at `/mcp/v1` ([MCP](mcp.md)); the API and the event
  connection refuse it.
- Rights are `see`, `control`, `configure` and `administer`, for the whole
  home, for places or for single devices (at most 500 devices per person);
  the widest that applies wins. Protected kinds need their own right. The core
  checks rights in one place, on the command path
  ([architecture.md, "Access"](../architecture.md#access)).
- A question to an AI model that names MCP servers (`language_model`'s
  `ask` with `tools`) needs `control` of each server as well, its asker's
  on the command path, a rule's owner's (who last saved it) when it is saved
  and each time it asks; the module is given its own ids for them
  ([online services](../modules/online.md#mcp-servers-tools-for-an-ai-model)).
  Programs of the commands module are given by their devices alone
  ([commands](../modules/commands.md)).
- A person in a [group](#groups-of-people) has its rights and their own
  together: what they may do (`Person.effective`, `Session.rights`) is what
  every check of a person's rights reads.
- **Chat** has a right of its own in the same document (`Rights.chat`):
  `level` `full` (start conversations and be added to them), `invited`
  (take part in conversations someone added them to; start none, except a
  direct one with an administrator of the home) or `none`, and `with`, the
  groups whose people this person may be in a conversation with. How a
  person's groups and their own join for it is under
  [groups of people](#groups-of-people). One check decides every chat
  action, on top of the access check every request passes
  ([chat](#chat-kept-in-homesm)); a tool's and a home link's token are
  refused on every chat route (`forbidden`), and an AI assistant's token as
  everywhere outside `/mcp/v1` (`unauthorized`).
- Sign-in attempts are limited per user name and per network: 5 failures
  within 15 minutes, wrong passwords and wrong codes counted together, then
  a wait of 30 s that doubles with each further failure, up to 15 minutes.
  Each failure is an entry of the activity log (`GET /history/activity`),
  which names the user name only when it is one of the installation's. A
  network is an IPv4 address (an IPv4-mapped IPv6 address counts as the
  IPv4 address it carries) or the first 64 bits of an IPv6 address, on the
  home's own network as from the internet and through the relay. A user
  name the installation does not have is counted and held up as one it
  has, and answered as a wrong password is, in the same time. The core
  counts at most 1,000 networks and 1,000 names it does not have; a full
  table lets its oldest entries go, never the count of a user name of the
  installation, so after more than 1,000 made-up names within 15 minutes a
  made-up name's wait can end before a real one's would
  ([architecture.md, A83](../architecture.md#the-main-decisions)).
- The core works on one password at a time, whatever it is asked for (a
  sign-in, the current password, a password or a PIN set or tried, the
  first run, an invitation). The others wait, at most 10 s, one from each
  address and each signed-in person, 8 of the household and 8 from
  elsewhere; one more is `429 too_many_attempts` with `retry_after_s` 2,
  counts as no failure and changes nothing.

### The second step

- **A code from an authenticator app** (TOTP, RFC 6238: HMAC-SHA1, six
  digits, a new one every 30 s). A person turns it on for themselves, from a
  signed-in browser and with their password: `POST /people/{id}/second-step`
  answers a secret and its `otpauth://` address, which the UI shows as a QR
  code. It counts once the first code is confirmed
  (`.../second-step/confirm`), within 10 minutes and with at most 5 wrong
  codes.
- **Signing in** then asks for the code after the password: without one the
  answer is `401 second_step_needed`, with `field` `/code`. A code is
  accepted from the 30 s before its own to the 30 s after, for clocks that
  differ a little, and only once.
- **Recovery codes:** confirming answers 10 codes of 12 letters and digits,
  shown once and kept only as hashes; each signs in once in place of a code.
- **Turning it off:** the person, with their password, or an administrator for
  someone who lost their phone (`DELETE /people/{id}/second-step`). A tool's
  token can do neither. Turning it on and off is recorded in the record of
  changes (`person.second_step_on`, `person.second_step_off`) and in the
  activity log; it is not undone. Setting a password, one's own or
  another's, is recorded there too (`person.password_set`, with who set
  it), and is not undone.
- **A new password ends the sessions made with the old one:** `PATCH
  /people/{id}` with `password` ends every signed-in browser of the person,
  wall panels among them, and its event connection at once, but the one that
  asks; set by an administrator for someone else, all of theirs. Tokens of
  tools, paired phones, assistants, calendar app passwords and links between
  homes were not made with the password and stay; each is ended on its own.
- **Where it is kept:** the secret and the recovery codes' hashes are in
  `secrets.db`, not in `home.db`, so a copy of `home.db` alone does not give
  them away ([architecture.md, "Storage"](../architecture.md#storage)).

### Hours and the home network

- **Hours.** A person's rights may hold `valid`: a first and a last day, and
  weekly periods of days and hours, in the home's time zone ("Tuesdays
  9:00–12:00", "from Friday to Sunday"): the zone of the home a request is
  for, its own or the installation's
  ([below](#a-homes-time-zone-and-location)), and at signing in the
  person's own home's; at most 14 periods. A person whose groups all have
  weekly hours has rights only within both the groups' and their own, when
  either has any. Outside them
  the person has no rights: signing in is refused with `403 outside_hours`,
  whose `opens` says when they apply next; every request of their sessions,
  tokens and AI connections is refused the same way, and so is a command;
  an event connection is sent `refused` and closed at the moment they end.
  Within them the right for protected kinds still applies, so a lock can be
  given for those hours alone. Rules and routines the person made keep
  running: they belong to the home.
- **The home network only.** A person whose rights hold `home_network_only`
  signs in, and uses sessions, tokens and AI connections, only from this
  machine and the home's network: loopback, the private ranges `10.0.0.0/8`,
  `172.16.0.0/12` and `192.168.0.0/16`, link-local addresses
  (`169.254.0.0/16`, `fe80::/10`), IPv6 unique local addresses (`fc00::/7`)
  and the IPv6 networks of this machine's own interfaces, where a home's
  devices get their global addresses. Anything else is refused with
  `403 home_network_only`.
  - Only the address of the connection itself is read. A header such as
    `X-Forwarded-For` or `Forwarded` is not believed: anyone can send one.
    Behind a proxy of one's own, every request has the proxy's address,
    unless the home is told of it: [behind a web
    server](#behind-a-web-server). (A public demo tells its visitors' shares of a limit apart by the last
    address of `X-Forwarded-For`, and nothing else by it: [a demo](#a-demo).)
  - One exception carries the address a connection really came from: a
    connection **from this machine** may begin with a PROXY protocol line
    (version 1, `PROXY TCP4 <source> <destination> <source port>
    <destination port>\r\n`, or `TCP6`), and its address is then the
    source the line names, judged as any address on this listener is. The
    first bytes of a connection from anywhere else are never read as such a
    line; a program on this machine is trusted as this machine already, so
    the line can only give it what the address it names has.
  - Tailscale's range, `100.64.0.0/10`, does not count: it is a way in from
    away, and the same range is the shared address space of internet
    providers. Someone who is to come in through Tailscale is not limited to
    the home network.
  - **A connection is judged by the door it came through.** Visitors
    through a tunnel module ([Tailscale](../modules/tailscale.md), the
    WireGuard VPN) are away, over IPv4 and IPv6, whatever address the
    tunnel gives them: a tunnel's addresses are private ones (`10.x`,
    `192.168.x`, `fd..`, Tailscale's `fd7a:115c:a1e0::/48`), which on the
    home's listener would count as the home's network. Such a module passes
    its visitors to the core through **the tunnel door**, a second listener
    on `127.0.0.1` and a port the system picks, which the core tells it
    when it starts it ([module protocol](module-protocol.md#the-tunnel-door)).
    The door serves the same routes as the home's listener. Each of its
    connections must begin with a PROXY protocol line, version 1, naming
    the visitor's address, within 5 s; without a valid line the connection
    is closed. Each of its requests is marked as arrived through a tunnel,
    with the visitor's address and no address of the home's listener, so
    nothing that asks "is this the home's network?" answers yes for it: a
    person limited to the home network is refused, `Session.home_network`
    is `false`, a module's set-up conversation is given no
    `client_address`, and speech clips are not served. Failed sign-ins and
    wrong codes through the door are counted under the visitor's address
    (an IPv6 address by its first 64 bits), apart from the same address at
    home and through the relay. A session started through the door gets a
    cookie without `Secure` and crawlers are not refused there: the page
    is plain HTTP inside an encrypted tunnel, which only the tunnel's own
    devices reach. The MCP endpoint answers such a visitor as near when the
    address the module named is of the tunnel's own network (private,
    link-local, `100.64.0.0/10`, unique-local IPv6), as it answers the same
    address on the home's listener: a token made in Settings works. A
    visitor with a public address came from the internet through the far
    end of the tunnel and is answered as from away, and so is one named
    with this machine's own address (loopback), which no visitor through a
    tunnel is; OAuth is not offered through the door, so the MCP endpoint
    refuses them ([MCP](mcp.md#when-the-home-answers-from-away)). The core
    judges only the address the module names: a server at the far end that
    passes an internet visitor on with its own public address has it
    refused, while one that rewrites the source to its own tunnel address
    (port forwarding with masquerading) makes the visitor look like the
    tunnel's own network, and the MCP endpoint then answers it as near,
    with a token made in Settings.
  - Visitors through the relay ([remote access](../remote-access/README.md)) are
    away, whatever address their stream names: a connection is judged by
    how it arrived. The core ends such a visitor's encryption itself and
    serves the connection with the same routes as its own listener, marked
    as arrived through the relay: it carries the visitor's address as the
    relay named it and no address of the home's listener, so nothing that
    asks "is this the home's network?" can answer yes for it, on a
    developer's PC as little as on the internet, where a relay's visitors
    have private addresses. Failed sign-ins and wrong codes of such a
    visitor are counted under their address (an IPv6 address by its first
    64 bits, whatever it says), apart from the home network's addresses. A session started through the relay gets a cookie marked
    `Secure`. The MCP endpoint and the OAuth addresses for AI assistants
    judge "from away" by the same mark
    ([MCP, "When the home answers from away"](mcp.md#when-the-home-answers-from-away)):
    such a visitor is served there as anyone from away is, through a
    connection made with OAuth while assistants may connect from anywhere,
    and never with a token made in Settings.
  - **Post-quantum or not.** The mark of a request through the relay also
    says whether its connection agreed a post-quantum key exchange (the
    hybrid X25519MLKEM768, [security](../development/security.md#what-protects-connections)).
    `Session.post_quantum` is that of the connection the request came on:
    `true` or `false` through the relay, `null` at home and through a tunnel
    module, where the connection crosses no TLS of the home's. A token and a
    signed-in browser keep the weakest connection from outside they were
    used on (`Token.post_quantum`): `false` from the first such connection
    that was not post-quantum until they end, written at once; `true` while
    every one so far was, written with `last_used`, so at most every 10
    minutes; `null` while never used from outside. A sign-in through the
    relay starts its session with its connection's. The AI assistants'
    connections keep none.
  - IPv4 networks of this machine's own interfaces outside the private ranges
    do not count: on a machine with a public address of its own, they are its
    provider's other customers.
- **Order.** The password is checked before either refusal, so neither says
  anything about a user name to someone who does not know its password.
- **The home stays reachable:** at least one administrator's rights, their
  groups' and their own together, have no hours (`conflict` otherwise).

### Behind a web server

A web server on HomeSM's own machine (Caddy, nginx, a NAS's or a hub's own)
may pass visitors on to HomeSM. All of them then come from this machine and
count as at home, also those from away. With `System.behind_web_server` on,
a request on the home's listener whose connection comes from this machine
and that has an `X-Forwarded-For` counts as coming from the **last** address
in it, the one the web server itself wrote, everywhere a visitor's address
is asked for: the home network, the count of failed sign-ins, the AI
assistants' near and away.

- It is off by default, and no such header is read then.
- It is never read on a connection from another machine, whatever the
  setting: anyone on the network could write one. A web server elsewhere
  has every visitor count as itself, as before.
- A last address that cannot be read is nobody's, and not at home. Without
  the header a request comes from this machine.
- With the setting on, whatever runs on this machine can name any address:
  it is trusted as this machine already. So is a web server that passes on
  a visitor's own header without adding to it: it must add the visitor's
  address or write the header anew, as Caddy, nginx
  (`$proxy_add_x_forwarded_for`), Traefik and Apache do.
- The PROXY protocol line from this machine needs no setting
  ([above](#hours-and-the-home-network)); Caddy writes one with
  `proxy_protocol v1`.

`PATCH /system` with `behind_web_server` turns it on and off, by an
administrator of the installation. Given when HomeSM was started
(`--behind-web-server`), it is on, `System.given_at_start` names it, and a
change is refused with `409 conflict`. Only an administrator of the
installation reads the three fields of this section and the next.

### The machine's own page

`System.own_page` is the page of the hub, NAS or computer that HomeSM runs
on: a `name` of up to 30 characters and an `address`, either a port
(`8088`: over `http` at the host the client reached HomeSM at) or an `http`
or `https` address without a user name, of up to 200 characters. A client
shows it as a button that opens it. None is set by default. HomeSM never
opens the page itself.

A client hides the button where only HomeSM answers: when
`Session.from_away` is there (the request came through the relay or a
tunnel module) and in a phone's linked app (`Session.linked`).

`PATCH /system` with `own_page` sets it, and with null takes it away, by an
administrator of the installation; `422` names the field that is wrong.
Given when HomeSM was started (`--own-page "SMHUB OS=8088"`), it is fixed as
`behind_web_server` is. Both settings are in the record of changes, which
can undo them.

## AI assistants

A connection for an AI assistant ([MCP](mcp.md)) is made in one of two ways:
in Settings, as a token shown once (`POST /tokens/assistants`), or by the
assistant itself from away, with OAuth on the home's own page
([MCP, "From anywhere"](mcp.md#from-anywhere)). Both are tokens of kind
`ai_assistant`, at most 10 for each person, and `GET /tokens` lists them
among the person's tokens. The local MCP server they are for is
[in testing](../README.md#where-it-stands).

- **`GET /assistants`** answers `Assistants`: the connections in the
  request's home, the newest first, the asker's own and for an administrator
  everyone's. Each has its person, its level (`see` or `control`), when it
  was made and last used and, for one made from away, the host that vouches
  for the client and when it ends by itself. With them: whether assistants
  may connect from away (`away`), and the address to give an assistant as a
  custom connector (`address`), while the home has an address at Remote Link:
  Remote Link's state is `connected` or `grace`
  ([Remote Link](#remote-link)).
- **`PATCH /assistants`** with `{"away": true}` lets assistants connect from
  away, and `false` stops it. It is the installation's setting, for an
  administrator, off until it is turned on. Linking the home to Remote
  Link does not turn it on, and it is turned off when the home is linked
  no more (`POST /remote-link/leave`, or the account no longer knows the
  home), because the address is gone. It is no licence check: nothing asks
  about a licence here.
  Turning it off ends no connection: those made from away stay listed and
  are refused until it is on again. The change is an entry of the activity
  log.
- **`DELETE /assistants/{id}`** withdraws a connection: the asker's own, or
  anyone's in the home for an administrator. The assistant's next request is
  refused, and what it drafted stays for a person to decide.
  `DELETE /tokens/{id}` does the same.
- **`POST /assistants/authorize`** is what the web UI's page at
  `/oauth/authorize` asks the core, with the parameters the page was opened
  with (`request`): only from a signed-in browser, never with a token; only
  from away; only while assistants may connect from away (`not_found`
  otherwise). Without `decision` the core checks the request and answers who
  the client is (`client`: its name, the host that vouches for it, the host
  the browser is sent to afterwards and whether that is a program on the
  person's own computer) and what the person may choose (`levels`). With
  `decision` `see` or `control` it makes the code and answers `redirect`,
  the address the page sends the browser to; `deny` answers a `redirect`
  that tells the client `access_denied`. A request the client is to be told
  about answers `redirect` with OAuth's error at once when the client is
  known by its own document, and `invalid` with the parameter as `field`
  when it registered itself: the page then says so and stays. One whose
  client or redirect address is wrong is refused and never sent on
  (`client_unknown`, `client_unreadable`, `redirect_refused`). Fetching
  clients' documents has its limits (`limit_reached` with `retry_after_s`:
  6 a minute for a person, 4 at one time for the home).
- **In the activity log**: a connection made from away ("connected the AI
  assistant ..."), a connection withdrawn, and the setting turned on or off,
  each by its person.

## Resources

| Path | What it is |
|---|---|
| `/health`, `/system` | whether the core answers; what this installation is (public), the home's time zone, and whether the sun is up at the home and when that changes (`sun`, by the home's location, which only administrators see) |
| `/system/setup` | the first run: the home and its first administrator; with `location`, `weather` adds the weather for that place once the home is set up ([maps](../maps.md#the-weather-of-a-new-home)) |
| `/system/safe-mode` | restart without modules and rules, or leave that |
| `/system/backups`, `/system/restore` | backups of the whole home, radios included: made, kept, downloaded, restored here or on another machine |
| `/remote-link`, `/remote-link/link`, `/remote-link/leave` | the home's Remote Link connection, for an administrator of the installation: its state, linking the home to an account, turning the link off and on, leaving the account ([below](#remote-link)) |
| `/system/interfaces` | this machine's own connections to the home's network, its cable ports and Wi-Fi adapters, as they are now (below) |
| `/maps/tiles/{source}/{z}/{x}/{y}`, `/maps/search` | the map's vector tiles and places for a typed address, fetched by the core from the map services and the tiles kept on this machine ([maps](../maps.md)); for a signed-in person, and for anyone before the first run is finished |
| `/maps/radar`, `/maps/radar/{source}/{area}/{frame}`, `/maps/radar/device` | the home's rain radar: its source, area and the pictures of the last two hours, each fetched by the core from the weather service when first asked and kept on this machine; the home's rain radar device for rules ([maps](../maps.md#rain-radar)); for a signed-in person |
| `/session`, `/session/sign-in`, `/session/sign-out` | signing in and out |
| `/people`, `/tokens` | people, with a sign-in or without, their rights, their tokens and signed-in devices; `/people/{id}/second-step` sets up and turns off a person's second step; `/tokens/assistants` makes a connection for an AI assistant |
| `/assistants`, `/assistants/{id}`, `/assistants/authorize` | the AI assistants connected to the home, whether they may connect from away, withdrawing one, and what the page that asks an assistant's person needs ([above](#ai-assistants)) |
| `/people/groups` | the groups of people of the home: their rights, how presence counts their people, their weekly hours and the home network only ([below](#groups-of-people)) |
| `/quiet-hours` | the home's quiet hours: when what rules send goes out quieter, in which rooms, and how ([below](#quiet-hours)) |
| `/adaptive-lighting` | the home's Adaptive Lighting: which lights follow the sun's colour through the day, the colour and level of this moment, and what is paused; `/adaptive-lighting/resume` ends a light's pause ([below](#adaptive-lighting)) |
| `/room-lighting` | each room's Room Lighting: its sensors and lights, the level by time of day, when they go off and how a change by hand holds them, its state and what it did (`/room-lighting/{id}/runs`); `/room-lighting/{id}/release` ends a hold ([below](#room-lighting)) |
| `/presence`, `/people/{id}/presence` | who is home and the household, a holiday, the sensors that confirm the home is empty, and the home's mode (`/presence/home-mode`, [below](#the-homes-mode)); a person's presence settings (role, tracking, who sees it, phones, tags, trackers and cars, their own phone's place, being on the map, the leave delay) and their history of arrivals and departures ([below](#people-and-presence)) |
| `/zones`, `/map`, `/people/{id}/location` | the home's zones for people (its own circle, work, school); where people and things are now, in memory only; where a person's own phone says they are ([below](#zones-and-the-map)) |
| `/places` | the home, floors, rooms, zones; `/places/{id}/command` commands every part of a kind in a place |
| `/devices` | devices, their parts and capabilities; `/values`, `/command` per device; `/say` has a voice say a text on players ([below](#speech-clips-for-speakers)); `/firmware/check` and `/firmware/update` look for and install a firmware update ([below](#firmware-updates)); `/reconnect` brings back a device that does not answer ([below](#reconnecting-a-device)); `/uses` where it is used (rules, routines, scenes, screens, helpers, Adaptive Lighting, Room Lighting; people's rights and AI connections for an administrator); `/replace/check` and `/replace` put a new device in an old one's place ([below](#replacing-a-device)); `/devices/helpers` adds a helper: a switch, choice, number, timer, text, date or time, button, counter or weekly schedule of the home's own; a group of device parts of one kind, commanded as one; or a value worked out from others (sum, average, minimum, maximum, threshold, energy from power, a meter per period, a formula, time in a state and statistics over a stretch of time, [below](#helpers-over-a-stretch-of-time)); whether today and tomorrow are workdays ([below](#workdays-and-holidays)); a person's wake-up alarm that follows their calendar ([below](#a-wake-up-alarm)); a load that draws its power all the time, for something HomeSM cannot see ([below](#energy)); the home's surplus manager, which switches loads on the power the home has to spare ([below](#the-surplus-manager)) |
| `/system/screen`, `/people/{id}/screen` | the home screen's layers, the home's and each person's: what each changes over the generated screen (favourites, cards added, changed, moved and hidden in rooms and on pages of one's own, rooms moved and hidden) ([below](#the-home-screen)) |
| `/operations` | commands and long work in progress, with outcomes |
| `/firmware`, `/firmware/check` | firmware updates in the home: the modules that update firmware, when updates were looked for and will be next, the devices with one, and those whose firmware is too old for their module ([below](#firmware-too-old)); looking for every device now ([below](#firmware-updates)) |
| `/marketplace` | the marketplace: the catalogue's items as this version of HomeSM can use them, each under its label, what is installed from it, and why the list is empty when it is; `/marketplace/refresh` reads the catalogue again; `/marketplace/items/{id}/install`, `/update` and `DELETE /marketplace/items/{id}` install a version of an item, update it and remove it; `/marketplace/link` and `/marketplace/link/install` look at an app of a GitHub repository and install it; `/marketplace/share` checks a file the person wants to share ([below](#the-marketplace)) |
| `/modules` | modules: state, memory, CPU, restarts; how their devices connect (`connects`) and the names people look for (`brands`); their networks, the homes each serves (`/modules/{id}/networks/{network}`, [below](#the-homes-a-network-serves)), stopping, starting and restarting one (`/modules/{id}/networks/{network}/stop`, `/start`, `/restart`), and the rooms their radios are in (`/modules/{id}/networks/{network}/radios/{radio}`); turning on and off; pairing, on one of a module's networks (`network`); set-up conversations, with what each is for, for one of its networks (`network`), whose steps are passed on as the module sends them; a developer module is marked (`developer`, [below](#a-program-of-the-administrators-own)) |
| `/qr` | a set-up step's QR code drawn as an SVG picture, from the text it holds ([module protocol](module-protocol.md#set-up-conversations)) |
| `/catalogue` | the capabilities, kinds and units this core knows; they change only with HomeSM's version, so it carries an `ETag`, answers `304` to `If-None-Match`, and is sent compressed to who takes gzip |
| `/holidays`, `/holidays/{country}` | the countries whose public holidays the workday helper knows, with their regions; a country's holidays in a year ([below](#workdays-and-holidays)) |
| `/hunches` | rules suggested from the home's habits, worked out once a night, and what a person answered to them ([below](#hunches)) |
| `/automation/{rules,routines,scenes,recipes}` | the documents of [rules](rules.md), their state and traces; a webhook's id, which is its secret, is read as `hidden` by whoever may not change automations (no `configure` for the whole home), here, on the event connection's topic `rules` and by an AI assistant, and a document sent with it is refused; `/automation/check` checks one without saving; a draft of an AI assistant is marked in its state (`draft`) and runs only dry until a person saves it ([MCP](mcp.md#drafts)) |
| `/automation/recipes/{id}/use` | a rule made from a recipe by filling its blanks; with `update`, a rule made from it before made again from it as it is now ([rules](rules.md#recipes)) |
| `/notifications` | the signed-in person's notifications; `/notifications/{id}/answer` answers one with an action |
| `/people/{id}/commands` | a person's commands of their own in their chats: a word (`/lights_off` on Telegram) that runs a routine as the person would, with their rights ([messages](../modules/messages.md#commands-of-ones-own)) |
| `/people/{id}/channels` | the channels outside HomeSM a person's notifications also go to (a Telegram chat, a Slack channel, a mailbox: device parts with the capability `messaging` the person may control), chosen by the person or an administrator; at most 8 |
| `/webhooks/{id}` | triggers the rules that wait for it, before any sign-in: the id is the secret. A body may be left out; one that is sent goes with the run and is JSON of at most 64 KiB (`400 bad_request` for one that is not JSON, `413 too_large` for a larger one, `408 body_stopped` for one of which nothing more arrived for 30 s); `202` when a rule waits for it, `404` when none does; `403` in a demo, and through Remote Link for a known crawler |
| `/history/samples`, `/history/activity` | recorded values and statistics; what happened and why |
| `/energy` | what the home's device parts used and cost over a day, week, month, year or a chosen period, measured and estimated, with the standing charges ([below](#energy)); `/energy/always-on` what the home draws all the time, measured or estimated, with its yearly cost and the parts that make it up; `/energy/headline` today so far against the home's usual same weekday by this time, for a sentence and three figures; `/energy/digest` a week or a month in facts, for the weekly line and the monthly letter, and `/energy/digest/mine` one's own switches for them ([below](#the-weekly-line-and-the-monthly-letter)); `/energy/roles` the parts' roles, the questions waiting and the home's energy settings, with the answers to the questions and a meter replaced (below); `/energy/tariffs` the home's tariffs per medium and the presets of a device price ([below](#tariffs)); `/energy/plan` what the home's rules will run on devices that use energy in the coming hours, and the best time to start the washing ([below](#tonights-plan)); `/energy/calibrate` a part's power measured by switching it, on request ([below](#calibration-by-switching)); `/energy/alerts` the home's ready-made alerts (a part left on, a meter not heard, far above usual, the price above a level), each off until turned on, and those active now ([below](#the-energy-device-and-ready-made-alerts)) |
| `/calendars`, `/calendar` | every calendar a person may see: kept in HomeSM, synced with an account, read from a link, and the holiday layers; one stream of time items over them, each day's counts, a person's sets and view; a calendar's events made, changed, written out, brought in and given as a feed; a synced calendar read more often while the tab is touched (`/calendar/watch`), read now (`/sync`) and allowed to be written (`/allow-write`) ([below](#calendars)) |
| `/lists` | the home's lists of shopping, things to do and chores, each of a kind, one of each kind the default: items with a text, a done mark, an optional due date or time and who added and ticked off each; `/lists/{id}/items` adds (or brings back), changes, ticks off, moves and removes items, `/lists/{id}/clear` removes the ones that are done, `/lists/{id}/undo` takes a tick or a removal back, `/lists/{id}/remembered` is what the list remembers, `/lists/{id}/export` writes the list out as a file and `/lists/{id}/import` brings items in from one ([below](#lists-kept-in-homesm)) |
| `/chat` | chat between the people of a home, off until an administrator turns it on: its settings; `/chat/people` whom the asker may talk with; `/chat/conversations` the asker's conversations, their members, messages, reactions, pins, buttons, read marks, alerts and saving; `/chat/pictures` a message's picture; `/chat/search`; `/chat/export` saving all of one's own; `/chat/mine` erasing one's own messages; `/chat/erase` erasing the home's chat ([below](#chat-kept-in-homesm)) |
| `/changes` | the record of changes: who changed what and when, with the versions before and after; `/changes/{id}/undo` puts the version before back |
| `/automation/replay` | a rule, saved or a draft, run against recorded history over a past period: when it would have run and what each run would have done, with nothing sent ([rules](rules.md#replay)) |
| `/automation/rules/{id}/moments`, `/automation/moments` | when a rule, saved or a draft, would fire from its calendar triggers in the next 14 days ([rules](rules.md#calendars-in-rules)) |
| `/automation/next`, `/automation/rules/{id}/skip` | when the home's rules will run in the next hours (at most 48) from their triggers planned by time, each moment with what a plan needs to say it ("cheapest", the devices); leaving one run of a rule out ("Not tonight") and taking that back ([rules](rules.md#when-rules-run-next)) |
| `/people/{id}/multihome`, `/homes`, `/system/summary` | Multihome: a person's switch; their homes, adding one with a code, opening one, showing its devices here; the home at a glance ([below](#several-homes)) |
| `/homes/codes`, `/homes/join`, `/homes/granted` | the codes that add this home to someone's Multihome, redeeming one (core to core), the links other homes hold and cutting one ([below](#several-homes)) |
| `/installation`, `/installation/homes` | this installation and its homes: adding another home, renaming one, removing an empty one ([below](#homes-of-this-installation)) |
| `/installation/energy-sharing` | in a building, how its flats share its solar and its common use, by a key, each flat billed its share ([below](#shared-solar)) |
| `/package`, `/installation/import`, `/installation/homes/{id}/move-away`, `/system/backups/{backup}/homes` | moving a home: its package, bringing one in, removing one that moved elsewhere, restoring one home from a backup ([below](#moving-a-home)) |

**Networks** are part of their module (`Module.networks`, the
[module protocol's networks](module-protocol.md#networks)): a Zigbee
network, Bluetooth heard through adapters and proxies, each with what it
runs on, its channel, whether devices join through a pairing window and the
module's set-up conversations that change it. Their ids are the module's,
so they are read with `/modules` and the topic `modules`, a pairing
window is opened on one with `POST /modules/{id}/pairing` and its
`network`, and a set-up conversation it lists in `setup` is started for it
with `POST /modules/{id}/setup` and its `network` (one that sets a new
network up, without). A network the module does not report is refused
(`422`). A device names the network it is on (`Device.network`, within its
module); a device of a module with exactly one network of a kind is on that
one. Reading networks needs no right beyond signing in; opening a pairing
window and the set-up conversations need `configure` for the home. In an
installation of several homes a network serves some of them or every one,
and a home sees only the networks that serve it
([below](#the-homes-a-network-serves)).

**A network's map.** A network with `map` tells who hears whom on it
([module protocol](module-protocol.md#a-networks-map)): `POST
/modules/{id}/networks/{network}/map` has the module read it again (`202`
with the operation `network_map`, by whoever may stop and start the
network; `409 conflict` without `map`, while it is being read, or while the
network does not run), and `GET` gives the last map read since the core
started, in memory only: when it was read, and each link from one end to
the other, a device by HomeSM's id or one of the network's radios, with
how well (`lqi`) and what the second is to the first (`relation`). A link
to a device HomeSM does not know, or the person may not see, is left out
and counted (`hidden`); not read since the core started is `404`.

**Stopping and starting a network.** A network with `control` is stopped,
started and restarted with `POST /modules/{id}/networks/{network}/stop`,
`/start` and `/restart` ([module
protocol](module-protocol.md#stopping-and-starting-a-network)): a network
that serves one home alone ([below](#the-homes-a-network-serves)) by those
with `configure` for that home, any other by those who turn modules on and
off, an administrator of the home, in a building `configure` for the
installation. Each answers `202` with the operation
(`network_stop`, `network_start`, `network_restart`), which ends as the
module reports it: `done` once the network is `stopped` or `running`,
`failed` with the module's `error` in plain words. A stopped network stays
stopped when the module or the machine starts again, until it is started,
and its radio is free for another program meanwhile. Its devices are
`offline` with their values `unavailable`: commands to them are refused
(`503 device_unavailable`), and so is a pairing window on it (`409
conflict`); their names, rooms, rules and history stay, and starting the
network brings them back as they were. A network without `control` is
`409 conflict`, as is one that something else holds (its radio's firmware
being updated, a set-up conversation changing it); a network the module
does not report, or one that does not serve the request's home, `422`;
while the module does not run, `503 module_unavailable`. A module that
runs and says it is `failing` (every network of it failed: its only
radio unplugged, a start that did not come up) still takes these and its
set-up conversations, so its network can be restarted or its radio set up
again without restarting the module. Stopping and starting are in the
record of changes (`network.stopped`,
`network.started`, subject `network` `<module>/<network>`) and are not
undone there; a restart is not recorded.

**A network has no room of its own; each of its radios may be put in a
room** (`radios[].place`), with `PATCH
/modules/{id}/networks/{network}/radios/{radio}` and its `place` (`""`
takes it out), by a person with `configure` for the home and the room; in
a building, a network that serves several homes needs `configure` for the
installation. The
core keeps it in `home.db` by module, network and radio, as it keeps a
device's place; a module never knows it. It is in the home's backups and
in the record of changes (`radio.changed`, subject `radio`
`<module>/<network>/<radio>`), and an undo puts the room before back. It
stays while the network or the radio is away (the module off, starting or
failing, a radio unplugged), and goes when it is gone for good: the
module, reporting `ok`, no longer has the network (it was removed) or has
it running without that radio (it was replaced), or the room is removed.
A radio the module does not report now, or of a network that does not
serve the request's home, is `404`; a room of another home is left out of
`place`.

**A new device's name** (`Device.name`) is its module's `suggested_name`,
else the name the device carries (a part's label), else its model, else
its kind's title. When another device has that name already (letter case
aside), the core appends " 2", " 3" …: the first keeps it plain, and the
name is shortened to stay within 60 characters ("TRETAKT smart plug",
"TRETAKT smart plug 2", "TRETAKT smart plug 3"). A device says what it is
as its module tells it: `maker`, `model` (the product, "TRETAKT smart
plug"), `model_id` (the maker's code, "E22x4") and its `identifiers` (a
Zigbee address, a MAC address).

**Joining and leaving.** A device on a network says when it last joined
it or joined it again (`Device.joined_at`) and, while it is off it, when
it left (`Device.left_at`: it announced leaving, or was told to); it is
`offline` then, and its state for people is "Left the network". The
activity log records both, at the time the module gives: an entry
`network` whose `data` is `left` or `joined`, its `value` the
availability it brought (`offline`, `online`) when it brought one, in
place of an `availability` entry. A rule's `system` trigger `device_left`
fires when a device leaves its network ([rules](rules.md#when-triggers)).

**A device that does not answer** is `offline` (it left its network, or its
module cannot reach it), or `unknown` while its module and the network it is
on run (the module no longer lists it, or has not heard it since its network
started); a UI says "No answer" of such a device, not of one value that
cannot be read. **A device that is back** shows what it said before it went
away: its values that were `unavailable` are `stale`, with their last data
and time, until it reports again, and the core asks its module once to read
them ([module protocol](module-protocol.md#a-device-that-is-back)).

**This machine's connections.** `GET /system/interfaces` lists the
machine's cable ports and Wi-Fi adapters (`NetworkInterface`): each with
its state (connected, no cable, not connected, off), hardware address,
IPv4 and IPv6 addresses, a cable's link speed and, for Wi-Fi, the
network's name and how strongly it is heard. It is read from the
operating system when asked and never kept or watched, and HomeSM never
changes it: the machine's operating system owns its network settings, or on
an SMHUB the hub's own software.

- **Hardware decides, not names.** An interface is listed when a device is
  behind it (`/sys/class/net/<name>/device`): Wi-Fi when it has `wireless`
  or `phy80211`; mobile data (`mobile`) when its `uevent` says
  `DEVTYPE=wwan`, its driver is a modem's (`rndis_host`, `qmi_wwan`,
  `cdc_mbim`, `huawei_cdc_ncm`: an SMHUB's LTE module on RNDIS, a phone
  sharing its data), or the generic `cdc_ether` or `cdc_ncm` runs a USB
  device of a mobile modem's maker (SIMCom, Quectel, Huawei, ZTE, Sierra
  Wireless, Fibocom, Telit); Ethernet when it is of the Ethernet type and
  names no other kind of device in its `uevent` (`DEVTYPE`: Bluetooth, a
  USB gadget). Loopback, Docker's bridges and `veth` pairs, bridges,
  Tailscale, WireGuard and `tun` have no device behind them and are left
  out without a list of names. A machine with neither gets an empty list,
  and so does a container, whose `eth0` is a `veth`.
- **The state:** `off` when the interface is down or its radio is blocked
  (`rfkill`), `connected` when its `operstate` is `up` (or `unknown` with a
  carrier), `no_cable` for a cable port without carrier, `not_connected`
  otherwise (Wi-Fi that has joined no network).
- **Where it comes from** (Linux): `/sys/class/net` for the kind, the
  state, the hardware address and the speed; `getifaddrs` for the
  addresses; the kernel's nl80211 interface (generic netlink) for the Wi-Fi
  network's name, whether the machine is its access point, and the
  signal of the access point it joined; `/proc/net/wireless` for the
  signal when nl80211 has none. An SMHUB's kernel has no
  `/proc/net/wireless`. Each netlink answer is awaited at most 500 ms
  into a buffer of 16 KiB; anything that cannot be read is left out, never
  an error. Windows answers an empty list.
- **Who sees it:** `configure` for the home, as Settings › Connection, the
  page that shows it; the addresses and hardware addresses are not in the
  public `/system`.
- **Limits:** 16 interfaces, 16 addresses each.

**Lists are devices.** Each list is a device of the module `lists` with the
capability `list` ([capabilities](capabilities.md#lists-and-this-machine)):
it is named, put in a room, hidden and removed (with its items) through
`/devices`, its rights are a device's (seeing it needs `see`, changing its
items `control`, its kind `configure`, adding a list `configure` for the
home or the place it goes in), and rules add, tick off and remove items with
its commands ([below](#lists-kept-in-homesm)). **The machine HomeSM
runs on** is a device of the module `machine`, there from the first start:
its values are read like any device's, kept in history and used in rules. It
cannot be removed, only hidden. So is each home's **Energy device** (module
`energy`, [below](#the-energy-device-and-ready-made-alerts)), which also stays
in its home and in no room: `PATCH /devices/{id}` refuses its `home` and
`place`.

**Device descriptions.** A device that its module runs from a
[device description](device-descriptions.md) names it (`description`,
`<maker>.<model>`). A person's own descriptions are written, tried on a
device, saved and removed through the set-up conversation `describe` of the
described-devices module (`/modules/described/setup`), which the UI's
description editor answers
([described devices](../modules/described.md#describing-a-device)).

## People and presence

A person is one of the people of a home (`u_` ids), whether or not they sign
in. Presence belongs to the person: HomeSM follows whether each one is home,
from the hand and from their phones and tags, and works out the household
from them ([architecture.md, A38](../architecture.md#the-main-decisions)).

**A person.** `sign_in` says whether the person signs in, with `user` and a
password. A person without one (a child with a tag, a grandparent who never
uses a screen) has no rights (`home: none`), sessions or tokens and cannot be
an administrator; `POST /people` with only a `name` adds one, and an
administrator gives them a sign-in later with `PATCH` and `user` and
`password` together. `colour` is one of 12 for the avatar, a circle with the
name's initials; the core gives one from the id when none is chosen.
`kids_name` is what the children of the home call the person ("Mum",
"Dad", "Oma"), at most 30 characters, set by the person or an
administrator (`PATCH`, null or empty takes it away): the Kids view names
them so ("Mum is busy", who got a wish, a wall panel's Kids view), and every
other place keeps `name`; without one the Kids view says `name` too.
`GET /people` and `GET /people/{id}` give it with `name`, to whoever may
learn that.

**A role in presence** (`role`, set by an administrator): `resident` lives
here and counts for the first, the last, everyone and nobody; `visitor`
visits, is followed like a resident and never counted with them, and has
triggers of its own ("a visitor arrives"). A new person is a resident unless
their rights have hours (a cleaner, a guest for a weekend); the first
administrator and every person from before roles are residents. While a
person is in a [group](#groups-of-people), the group's role counts in place
of their own (`Person.role` says the one that counts; their own, in
`PresenceSettings`, is kept for when they leave it). **Tracking**
(`tracking`) on or off: off, the person has no state, no history and no
sources, nothing about them is written, and they are left out of every count
and list of presence. For a person who signs in, turning it off is theirs: an
administrator may turn it off (an installer's account, a wall tablet's) and
on again, but not on again once the person turned it off themselves
(`tracking_off_by: person`, `409 presence_off`). For a person without a
sign-in it is the administrators'.

**A person's presence** (`Person.presence`): `state` (`home`, `away`,
`unknown`) with `since`; `asleep` with `asleep_since`, only while home; the
zone they are in while not home, with `zone_since` ([below](#zones-and-the-map));
and for the person and administrators what decided it (`by`: `manual` with
the `person` who set it, `rule` with the document's `id`, `source` with the
`device` and `part`, `location` for their own phone's place), `stale` while
no source knows anything, `unsteady` when
it changed more than 6 times in the last hour, and `leaving` while a leave
is being confirmed. `Person.home` stays true or false, left out when unknown
or not visible to the asker.

**Sources** (`/people/{id}/presence`, `sources`): at most 8 device parts with
the capability `presence`, which every module that hears tags or phones
speaks: a phone on the home network (kind `phone`, the `phones` module,
`present` false 10 minutes after its last answer), a Bluetooth tag (120 s
unheard), a router's list of clients; or with a place on the map, a
tracker's `location` or a car's `vehicle`, home while the place is in the
home's circle ([below](#zones-and-the-map)). The person's own phone is one
more source while they let it say where they are (`own_location`). Setting
presence by hand is always there besides them. **A device that is a person's
source is that person's:** only the person and administrators see it, its
values, history and activity; for anyone else it is not in the home, its
rooms, groups, cards or counts. Modules never know whose it is. A part can be
the source of one person only (`409 conflict`).

**How sources combine.** For each tracked person, each source reads `home`
(`present` true), `away` (false) or `unknown` (no reading, or its quality is
not fresh); a source with a place reads `home` while it is in the home's
circle, `away` while it is out of it by more than its accuracy, `unknown`
otherwise ([below](#zones-and-the-map)); their verdict is `home` when any is
home, `away` when none is and at least one is away, `unknown` otherwise or
with none.

1. **Arrival is at once:** the verdict turning `home` makes the person home.
2. **Leaving is confirmed:** the verdict turning `away` makes the person away
   once it has stayed so for the person's `leave_delay` (2 min by default,
   0–30 min); a return within it cancels it and nothing fires. The source's
   own hold comes first (10 min for a phone, 2 min for a tag), so the
   person's page says how long leaving takes with each.
3. **The hand and the sources: the later change wins.** "I'm away" while the
   phone is still on the Wi-Fi makes the person away, the phone dropping off
   later changes nothing, and the phone coming back makes them home. Only a
   change of the verdict to `home` or `away` overrides the hand.
4. **Unknown freezes:** while the verdict is `unknown` the state stays,
   `stale`; after 24 hours stale it becomes `unknown`. A module restarting
   moves nobody.
5. **A first state is not a change:** from `unknown` to home or away fires no
   arrival and no departure, and writes no history.
6. **Asleep** is set by the person, an administrator, a tool acting for the
   person or a rule; setting it makes the person home, as by hand. It ends
   with "awake", when the person leaves, or after 16 hours.

The state, its `since`, the hand's last setting and a pending leave are kept
in `state.db`, so a restart moves nobody and loses no leave under way: a
pending leave counts from when it began.

**The household** (`GET /presence`, the topic `presence`) is worked out from
the residents whose presence is known, never set by hand except for a
holiday: `occupancy` is `someone_home` while a resident is home,
`everyone_asleep` while one is home and every one at home is asleep, and
`nobody_home` otherwise; with `residents_home`, `residents_known`,
`visitors_home`.

- **Becoming empty.** When the last resident at home leaves, the home is
  `nobody_home` at once, unless sensors are chosen to confirm it
  (`activity`: at most 20 parts with `occupancy`, `contact` or
  `media_playback`): then once none of them has shown movement, a door
  opening or closing, or a player starting for `window` (10 min by default,
  1–60) since the last departure, and at the latest `at_most` after it (1 hour
  by default, 1–4). Meanwhile it is `someone_home` with `emptying`. Movement
  while the home is empty never makes it occupied, nor anyone home.
- **A holiday** (`holiday`) is set by a person who may configure the home,
  with a last day (`until`) and an optional first day (`from`), at most 90
  days, in the home's time zone. It ends at the end of its last day, when
  someone ends it (`holiday: null`), or with `end_on_return` (true by
  default) when a resident comes home; a visitor does not end it. Rules read
  `on_holiday()`. A calendar may offer it, and on a home that lets it set it
  ([below](#the-holiday-from-a-calendar)); a rule never sets it.
- **Changes of the household** are activity entries `presence`
  (`{"occupancy": "nobody_home"}`, `{"holiday": true}`); its settings are a
  change in the record (`presence.changed`, subject `household` `home`).
- **The home's mode** (`home_mode`), Home, Away, Night or Holiday, is
  worked out from the household, the holiday and quiet hours, and chosen
  by hand and by rules ([below](#the-homes-mode)).

**Who sees what.**

| What | The person | Others who live here | Visitors | Administrators |
|---|---|---|---|---|
| Home, away, asleep, since when, and the zone ("At Work") | yes | while the person's `share` is `household` (the default); otherwise counted but not named | only themselves | yes |
| Where they are on the map | yes | while `share` is `household` and `on_map` is on | only themselves | while `on_map` is on |
| The household | yes | yes | no | yes |
| The home's zones | yes | yes | no | yes |
| What decided it, `stale`, `unsteady`, `leaving` | yes | no | no | yes |
| The history of arrivals and departures | yes | no | no | yes |
| The person's phone and tag as devices | yes | no | no | yes |
| `active` | yes | no | no | yes |
| Setting home, away, asleep | yes | no | for themselves | yes |
| Sources, leave delay, `share` | yes | no | for themselves | yes |
| Their own phone's place (`own_location`) | turns it on and off | no | for themselves | may turn it off |
| On the map (`on_map`) | yes, and only they turn it on again | no | for themselves | yes, unless the person turned it off |
| Role | sees it | no | no | sets it |
| Tracking off | yes, and only they turn it on again | no | for themselves | yes, unless the person turned it off |

`GET /people` answers a person who is not an administrator with themselves
in full and the people whose presence they may see, each with only `id`,
`name`, `colour` and `presence`. A person who lives here and a wall
panel's own person also get the people the calendars they see name (each
calendar's owner and the people it is for), with only `id`, `name`,
`colour` and `picture`, never where they are, and may read their pictures:
a busy time reads "Amy is busy" with her picture, also on a wall panel. A
visitor (a guest, someone who comes in through Remote Link and does not
live here) learns none of them, at home or away: their busy times read
"Someone is busy". One rule says who learns these names, for `GET /people`,
the pictures, an event's `list_readers` and the person ids of the
calendar answers alike: since an id is made of a name (`u_amy`), a
visitor gets every other person in a calendar answer (an `owner`,
`people`, `created_by`, in `GET /calendars`, `/calendar/items`, an event,
a list's events, the assistants' `read_calendar`) as a stand-in id of its
own, the same for that visitor and person while the core runs, and a
wish's answer names nobody to them. A condition of a card on the home screen
that the person may not know (a visitor's) does not hold.

**History** (`GET /people/{id}/presence/history`): the person's arrivals,
departures, sleep and waking, newest first, in pages of at most 500, read
from the activity log: entries `person` that hold the person in `data`
(`{"person": "u_amy", "home": true}`, `{"person": "u_amy", "asleep": true}`),
the source as their `device` and `part` when a source decided, and as their
cause whoever or whatever made the change: the person, an administrator, a
rule, a module. Entries from before the person was named in them are taken
by their cause. They are kept as long as history (10 days by default);
`state.db` holds only the current state, and a backup holds the history it
was made with. `DELETE` deletes them from every week, and is recorded as an
activity entry that says who deleted it and holds no times; it is not
undone. A week's file of a newer format is not deleted from: the request
then fails with its name, after the other weeks are deleted from. Removing
a person deletes their history. Places on the map and
zones entered and left are never kept ([below](#zones-and-the-map)).

**Removing a person** (`DELETE /people/{id}`) ends their sessions and
tokens and takes them out of every conversation of chat at once. In a home
that keeps a chat file the administrator chooses what happens to their
messages (`chat_messages`): they stay under their name, marked "no longer
here" (`stay`, when left out), or go (`go`), as a person's erasing of their
own does ([chat](#chat-kept-in-homesm)). This choice is open while chat is
off too.

**A person's own chat settings** (`/people/{id}/chat`, for the person
alone; no administrator reads or changes them): whether others see when they are writing and what they have read,
the outside channel that mentions and direct messages are told to without
the words, and, to read, who last set their password or turned off their
second step, and when ([chat](#chat-kept-in-homesm)).

**Active now** (`Person.active`, for the person and administrators): `now`
while the person has an open event connection or made a request in the last
2 minutes; `last`, the last use of any of their signed-in browsers and
devices. It is read from what the core holds in memory and stores nothing
new; it never sets presence.

**Are you home?** `Session.home_network` says whether this connection comes
from the home's network, judged as for `home_network_only`: the home screen
asks a person marked away who uses HomeSM from there, once in a session,
"You're marked away. Are you home?". The browser never sets presence by
itself, and never the other way: a tunnel module (Tailscale, the WireGuard
VPN) and Remote Link's relay count as away, and someone at home may use
either.

**Several homes.** `/system/summary` holds `people_home`, the residents at
home there, when the link's person may see the household in that home.

**Limits:** 100 people in a home; 8 sources per person; a leave delay of 0–30
minutes; 24 hours stale before unknown; 16 hours asleep at most; unsteady past
6 changes in an hour; 20 sensors that confirm the home is empty, a window of
1–60 minutes, at the latest 1–4 hours; a holiday of 90 days; a page of history
of 500 changes; the topic `presence`, the whole object, at most 100 people.

### The holiday from a calendar

The home's holiday is still set by a person; a calendar may suggest it, and
a home that opts in lets a trusted calendar set it. Rules never set it.

- **The events that count:** an event that lasts at least one night (it
  spans two dates or more) and whose `people` include every resident of the
  home; the days also count when each resident's own calendar marked
  `vacation` covers them (calendars a resident owns or that are for them):
  a change of an event in such a calendar suggests the days of that event
  that every resident's vacation calendars cover, two dates at least, and
  sets them by itself only when every one of those calendars is trusted.
- **Suggested** (`holiday_from_calendars` `suggest`, the default). When
  such an event is added or changed and starts within 90 days, the people
  who may configure the home get a notification ("Italy, 3–10 August,
  covers everyone who lives here. Put the home on Holiday for those
  days?") with the actions `holiday_on` (Put on Holiday) and `holiday_no`
  (No), answered with `POST /notifications/{id}/answer`: those of them
  who see the event at `busy` or above, and nobody when none of them
  does. Its title is at each reader's level; at `busy` it reads "An event
  covering everyone".
  Nobody answering, it comes once more the day before the event starts,
  at 09:00 of the home's day when that is at least 12 hours after it was
  first asked; `holiday_no` asks again only when the event's dates change.
  The questions are kept in `home.db` (`holiday_question`, one an event,
  at most 64 in all, the oldest going), so an answer after a restart still
  counts and the day-before question still comes.
  `holiday_on` sets the holiday as by hand (`from`, `until`, `end_on_return`
  on), cut to 90 days with a note, and the holiday keeps its event
  (`holiday.event`): the Presence page says "Holiday from Italy". When the
  event moves, a notification asks `holiday_move` ("Italy moved to 4–11
  August. Move the Holiday too?") or `holiday_keep`; when it is removed or
  cancelled, `holiday_end` or `holiday_keep`, each to the same readers as
  the suggestion.
- **What the holiday says of its event.** `GET /presence` and the topic
  `presence` give `holiday.event`'s `calendar` and `event` only to an
  asker who sees that calendar at `busy` or above, and its `title` only at
  `titles` or above; anyone else gets the holiday's `from` and `until`
  alone, so a hidden calendar's id never reaches them.
- **Set by itself** (`holiday_from_calendars` `automatic`, set by a person
  who may configure the home with `PATCH /presence`). Such an event on a
  calendar an administrator marked `trusted` (a calendar kept in HomeSM,
  trusted when the event is saved) sets the holiday when it is saved
  (`holiday.event.automatic`), with a notice ("The home is on Holiday
  from 3 to 10 August, from Italy"), to the same readers as a suggestion,
  whose action `holiday_undo` ends it;
  the holiday follows the event when it moves and ends when it is removed.
  An event on a calendar that is not trusted only ever suggests.
- **A holiday changed by hand** no longer follows its event.

### Zones and the map

**A zone** is a circle on the map with a name, an icon and a radius: Work,
School, the grandparents'. Zones are the home's, not a person's own. **The home is a zone by itself:** its circle is
around the home's place (`home_radius`, 100 m by default, 30 m to 1 km),
and a rule names it by the home's place, as for arriving home. Besides it,
a home has up to 32 zones of its own, each with a radius of 50 m to 50 km
(`GET /zones`; `PUT /zones`, all at once, by a person who may configure the
home, recorded as `zones.changed` and undone). A zone's id is made from its
name when it is added (`z_work`) and stays when it is renamed. A home
without a place has no circle of its own; its other zones still count.

**Where a place comes from.**

- **A device part with `location`:** a tracker, a robot mower, a pet's
  collar; latitude, longitude and accuracy
  ([capabilities](capabilities.md#where-things-are)).
- **A car's `vehicle`:** its latitude and longitude, as its maker's service
  says.
- **A person's own phone**, while they let it say where they are
  (`own_location`, off until the person turns it on): the web UI on that
  phone, while it is open and on a secure page (`https`, as browsers ask),
  once the browser asked the person and they allowed it, sends its place
  with `PUT /people/{id}/location` when it moved 50 m or more, at most every
  30 s, and again every 5 minutes while it stays. The phone app sends the
  same request. A browser that was never allowed sends nothing, so a
  laptop at home does not say where its owner is. Turning `own_location`
  off forgets the place at once.

**Kept in memory, the latest only.** The latest place of each part and of
each person's own phone, the zone it is in and each person's zone are held
in memory: never in history, the activity log, `state.db`, the record of
changes or a backup, and never given to a module. A restart forgets them;
the next place a source gives puts the person in their zone again, which,
as a first state, fires nothing. A person's own place counts for presence
and zones for 15 minutes after it came, then it is shown with its time and
decides nothing; a device's counts while its values are fresh.

**In a zone.** A place is in a zone when it lies inside the zone's circle
and its accuracy is no worse than the zone's radius; of several, the
smallest. It stays in that zone until it lies outside the circle by more
than its accuracy, and at least 30 m, so that a phone at the edge does not
come and go; a smaller zone it comes into inside a larger one takes over at
once. A place too inaccurate for any circle around it changes nothing.

**Presence from places.** A source with a place reads `home` while it is
in the home's circle, `away` while it lies outside it by more than its
accuracy and at least 30 m, and `unknown` otherwise; it then counts with
the other sources by the rules above: arriving at once, leaving after the
leave delay. **A person's zone** (`Presence.zone`, with `zone_since`) is the
zone of the latest place among their sources and their own phone, while
they are not home: "At Work since 8:02". Coming into a zone and leaving it
fire the `presence` triggers whose `place` is that zone, with `arrives` and
`leaves` ([rules](rules.md#when-triggers)), and `person_at` reads it. They
are not written to the activity log, and a person's presence history holds
their arrivals at home and departures from it alone.

**The map** (`GET /map`, the topic `map`) holds what the asker may see of
where people and things are now:

- **a person** where their latest place puts them, for whoever may see
  their presence (the table above), while their `on_map` is on, as it is
  by default (nothing shows until a source with a place is linked or their
  phone shares); off, only the person sees themselves there, and their presence and zone show as
  before. `on_map` is the person's: an administrator may turn it off, and not
  on again once the person turned it off (`409 presence_off`); for a person
  without a sign-in, the administrators';
- **a device part with a place** for whoever may see the device, unless it
  is a person's source, which shows as that person;
- each with its accuracy, when it was said and the zone it is in.

The zones themselves (`GET /zones`) are for the people who live here and
those who may configure the home, not for visitors. `Session.own_location`
tells a browser of the person's to send its place.

**Limits:** 32 zones in a home besides its own, each named in at most 40
characters, unique in any case; a radius of 50 m to 50 km, the home's of
30 m to 1 km; a person's own place at most once every 10 seconds, counted
for 15 minutes; staying in a zone up to 30 m or its accuracy outside it;
the topic `map` at most once a second, with at most 100 people and 500
parts.

## A person's picture

A person may have a picture of their own for their avatar (`GET`, `PUT`,
`DELETE /people/{id}/picture`); without one, the avatar is their initials
in their colour.

- **Made in the browser.** The page crops, turns and edits the photo
  (brightness, contrast, colour) and sends a square of 256 × 256 pixels,
  WebP, or JPEG where the browser writes no WebP. The core takes a WebP,
  JPEG or PNG of at most 64 KiB, by its first bytes (`invalid` otherwise,
  413 `too_large` above), does no image work of its own and keeps it as it
  is, in `home.db` (so backups carry it).
- **Who:** the person themselves and administrators set and remove it;
  whoever may see the person sees it, and so do a person who lives here and
  a wall panel's own person when a calendar they see names the person
  (`GET /people`). The people of a direct or a group conversation in chat
  see each other's, a guest too, as they see each other's name and colour
  there, for as long as they share one; in a direct conversation also that
  of the other person while they are out of it but of the home still
  (`out`). It is the picture alone: it lists nobody in `GET /people`, tells
  nothing of anyone's presence and gives no right. The home's own
  conversations (Family) give nobody a picture, and a wall panel's own
  person sees by chat none they would not see without it.
- **Served for keeping.** `Person.picture` is its version; the address with
  `?v=` and the version is served with `Cache-Control: private,
  max-age=31536000, immutable`, so browsers ask for it once. The core reads
  it from `home.db` for each request and keeps none in memory. Open pages
  hear of a new one with the topic `presence`.
- **Not in the record of changes,** and a home's package for moving it
  carries no pictures.

## Groups of people

A group gathers people who should have the same: "Cleaners",
"Grandparents" (`Group`, `/people/groups`, `g_` ids). It holds rights in
the same shape as a person's, how presence counts its people, optional
weekly hours ("not after 22:00") and optionally the home network only.
Administrators make, rename, change and remove groups; anyone else sees
only their own groups.

- **Several groups.** A person is in no group or in any number of them
  (`Person.groups`, in the home's order; `Session.groups` every group the
  signed-in person is in, directly or through a group inside one), set all at once with `PATCH
  /people/{id}` and `groups` (an empty list takes them out of every group)
  or from the start with `POST /people` and `groups`. Bob may be in Guests,
  Garage and Summer house. Changing someone's groups leaves their own rights
  as they are.
- **The broadest counts.** What a person may do (`Person.effective`,
  `Session.rights`) is their groups' rights and their own (`Person.rights`)
  joined: the widest right for the home, for each place and each device
  that any of them gives, protected kinds when any gives them. Someone in
  Guests and Hosts has what Hosts gives. Something given to a person, or
  another group, never takes a right away; to give someone less, take them
  out of a group or change the group. A person without a sign-in has no
  rights in any group.
- **Limits hold only when every group has them.** A group's weekly hours
  (`rights.valid`, which holds only `weekly`: dates are each person's own,
  such as a guest's "Friday to Sunday") and its home network only are part
  of what it gives, so a group without them gives more: a person's groups
  together have weekly hours only when each of them has some (then any of
  their periods), and the home network only when each asks for it. These
  hold for the person as well as their own: within both their groups'
  weekly hours and their own hours, when either has any, and from the
  home's network when either asks for it.
  `Person.effective.valid.group_weekly` names the groups' hours. Outside
  them it is as for any hours ([above](#hours-and-the-home-network)):
  signing in is refused, sessions, tokens and AI connections are refused,
  event connections are told and closed, commands are refused.
- **Presence:** the groups' role counts for their people in place of their
  own while they are in them: living here (`resident`) when any of their
  groups says so, else visiting.
- **Groups inside groups.** A group may sit inside one other group of the
  home (`Group.parent`; left out at the top), four levels deep at most:
  Guests › Weekend guests › Summer house guests › Pool and sauna. Someone
  in a group is in every group around it as well, through it: what they
  may do, the hours and the home network only that hold for them and how
  presence counts them are worked out from all the groups they are in,
  directly or through an inner one, by the rules above, so an inner group
  only adds. `Person.groups` names the groups a person is in directly;
  `Group.people` its people directly; `Group.effective` what its people
  have from it and the groups around it together. A group made inside
  another (`POST` with `parent`) starts, for what is left out, with no
  right of its own, the weekly hours and the home network only that hold
  there, and counting its people as they count there.
- **Moving a group** inside another or out to the top is `PATCH
  /people/groups/{id}` with `parent` (a group's id, or null for the top);
  the groups inside it go with it. It is refused (`422 invalid`, `field`
  `/parent`) for a group of another home, for the group itself or one
  inside it, and where it and the groups inside it would be deeper than
  four levels; and (`409 conflict`) where it would leave the home without
  an administrator at all hours or Hosts with nobody in it.
- **Four ready-made groups** are in every home from the start (`preset`).
  They can be renamed and changed; their `name` is null until renamed, and
  the UI shows them by `preset` in the viewer's language. The rights model
  has no right by kind of device ("lights", "music"), so their rights are
  the nearest it can say, and an administrator gives rooms on the group's
  page:

| `preset` | Who | Rights | Chat | Presence |
|---|---|---|---|---|
| `hosts` | the owners | `administer` the whole home, protected kinds | `full` | lives here |
| `young_ones` | the owners' children | `control` the whole home, no protected kinds (locks, alarms, garage doors), nothing to configure; their own rooms are given to each child | `full`, `with` Hosts, Inner circle and Young ones | lives here |
| `inner_circle` | relatives, close friends | `control` the whole home with protected kinds (the front door), nothing to configure | `full` | visits |
| `guests` | the cleaner, the babysitter, a weekend guest | nothing for the whole home until the rooms they share are given; the home network only; no protected kinds; each guest's own dates | `invited` | visits |

- **Chat in the groups** (`Rights.chat`). The ready-made groups' chat rights
  in the table are what the core assumes while nothing is written: they cost
  no row, and a group's answer shows them as its own; a save that hands a
  ready-made group's default back stores nothing for chat, so that a later
  default reaches the home. A person in none of the groups has `full` when
  they live here, else `invited`: in what a person may do
  (`Person.effective`, `Session.rights`) `level` is left out where nobody
  set one, and chat's own check gives that. A group whose `chat` is left
  out sets nothing: it neither gives nor takes; a group an administrator
  makes starts that way.
  - **The level:** among the groups that set one, those around them
    included, and the person's own rights, the widest of `full`, `invited`
    and `none` counts, as for other rights. So `none` on a person takes away
    nothing a group gives: to stop one person's chat, an administrator takes
    them out of the groups that give it, or sets those groups to `none`.
  - **`with` is a limit.** A person who has a `with` in any of their groups
    or in their own rights may be in a conversation only with people whom at
    least one of those lists names (`Person.effective.chat.with`, every group
    they name together). A group, or own rights, that set no `with` add
    nobody and do not lift the limit. To let one child talk with more people,
    an administrator adds a group to that child's own `with`; adding it to
    the list of Young ones does it for every child. A `with` that names a
    group which is removed loses that group, and the page of rights shows it;
    a `with` left empty leaves only the home's administrators. An
    administrator of the home is in no one's `with`: everyone who has chat
    may start a direct conversation with them, whatever `with` says. An
    administrator's own `with` still limits the conversations they are
    added to and the direct ones they start. Who may talk to whom is checked for every
    member of every conversation ([chat](#chat-kept-in-homesm)).

- **The home stays reachable.** Hosts is never removed (`409 conflict`), and
  always has someone in it, directly or through a group inside it: the
  last such person is not taken out of it or removed, and the last group
  that brings people into it is not moved out (`409 conflict`). Every
  change of a group, of where it sits or of who is in one keeps an
  administrator at all hours, judged on their groups' and their own rights
  together ([above](#hours-and-the-home-network)).
- **Nobody is put in a group by itself**, except the person who sets a
  household up at the first run, who is in Hosts from the start, with their
  own rights as always.
- **Removing a group** (`DELETE /people/groups/{id}`) leaves its people
  with what it gave them, and in their other groups: the group's rights
  are written onto each as their own, its home network only too, and its
  weekly hours within their own hours (a person whose hours never met the
  group's keeps no rights); and those in it directly are put in the group
  it sat inside. The groups inside it move up a level, into the group it
  sat inside or to the top, each with the removed group's rights joined
  to its own by the rules for several groups, and living here when either
  did, so that their people keep what they had. Where that would make
  more than 14 weekly periods or 500 devices, it is refused (`409
  conflict`) until that person's hours or that group's rights are made
  simpler.
- **The record of changes:** `group.added`, `group.changed` (undone like any
  change) and `group.removed` (not undone), subject `group`, the version its
  `name`, `preset`, `rights` and `role`. Who is in a group is part of each
  person's version (`groups`), so changing someone's groups is a
  `person.changed` and is undone like one. Where a group sits is part of
  its version (`parent`), so moving it is a `group.changed`, undone like
  one and checked as a move is. The rights written onto a group's people
  when it is removed are a `person.group_removed` each, and the groups
  inside it moved up a `group.parent_removed` each, neither undone.
- **Open pages follow:** the topic `groups` carries the groups as `GET
  /people/groups` answers the asker whenever a group or who is in one
  changes; `presence` and the people follow too.
- **Several homes:** in a household, where people and their rights are the
  installation's, groups are the installation's too, the same in every
  home: a group's right for the home covers every home, and a right for a
  place covers that place's home. In a building, groups are each home's,
  as memberships are: a person is in any of the groups of each home they
  belong to, and that home's administrators manage its groups
  ([below](#a-building)). Turning a household into a building, or back,
  writes each person's rights with their groups' onto them, as removing a
  group does, and every home starts with the four ready-made groups.
- **Limits:** 32 groups in a home; a name of 1–40 characters; a group's
  rights hold at most 500 devices and 14 weekly periods; one group around
  a group at most, and four levels.

## Menus and presets

Each person's main menu, in their own order and for each kind of screen,
and what administrators decide each menu may hold: for everyone in the
home, by presets given to groups and people, and for one person
([architecture.md, A46](../architecture.md#the-main-decisions)). Nothing of
it is a right: what anyone may do is what their rights say, and a page a
menu leaves out opens from its address and from links for whoever may use
it. The core never refuses anything because a menu leaves it out.

- **A person's own menu** (`GET /menu`, `PUT /menu`, `Menu`) is theirs,
  the same in every home and every browser: the main menu items they hide
  (`hidden`), the order they put them in (`order`), and whether the menu
  starts folded to the side, as icons (`folded`). The UI folds and unfolds
  it with a button, which saves `folded`, so the menu starts as it was
  left. With them go two choices of how the UI meets them: `more_options`,
  whether the home screen's editor offers more options ("More options" in
  its bar) and lists offer theirs (steps, tags, stars and rewards, turns,
  prices, photos, stores, saved views and templates), and `technical`,
  whether technical details show ("Show technical details"). Neither
  changes what a screen shows to anyone or what anyone may do. `PUT` takes
  them (`MenuChoice`): every field left out stays as it is, and `null` is
  refused (`invalid`) but for a kind of screen (below); it answers the
  whole `Menu`. Only the person changes their own, one change after the
  other, so that two sent together both stay.
- **The order.** `order` names main menu items in the order the person
  chose, `settings` among them where they put it. The menu shows its items
  in that order. An item the order does not name (a page added later, or
  one never moved) stands right after the item that comes before it in the
  standard order, first when it is first there; an id the page does not
  know is passed over. An empty order is the standard order, the order of
  the ids below.
- **Kinds of screen.** The browser's width decides, and follows a resize:
  a phone (`phone`) is narrower than 600 px, a tablet (`tablet`) narrower
  than 1,024 px, a computer (`desktop`) from 1,024 px, the sizes the
  calendar's default views use. Every kind shows the menu of every screen
  (`hidden`, `order`) until the person gives it its own: `Menu.screens`
  holds the kinds that have one, each a `MenuScreen` (`hidden`, `order`).
  In `PUT /menu`, a kind left out of `screens` stays as it is; a kind given
  has a menu of its own from then on, each field given replacing its own
  and each left out staying as its own menu has it, or, for a kind that had
  none, copied from the menu of every screen as the request leaves it
  (`{}` gives the kind a copy); a kind set to `null` shows the menu of
  every screen again. `folded` is one choice for every kind: it counts only
  where the side menu shows, from 900 px. The kind picks only which items
  the shell draws and in which order: its layouts stay as they are, the bar
  at the bottom below 900 px and the side menu from 900 px.
- **What administrators leave out.** Three settings, each for
  administrators only (`forbidden` for anyone else), kept per home (below):
  - **For everyone** (`GET /menu/everyone`, `PUT /menu/everyone`,
    `MenuEveryone`): the main menu items left out of the menu of every
    person of the home, administrators' too.
  - **Presets** (`/menu/presets`, `MenuPreset`, `mp_` ids), made, changed
    and removed by administrators: a name, the main menu items it hides
    (`menu`), the Settings sections it hides (`settings`), the home
    screen's tools it hides (`home_screen`: `edit`, the home screen's Edit,
    and `more_options`, the switch in its editor's bar and on lists, so
    that they offer what they offer without it), and the groups and people
    of the home it is given to (`groups`, `people`). A group's preset holds
    for everyone in it, directly or through a group inside it
    ([above](#groups-of-people)).
  - **For one person** (`GET /menu/people/{person}`,
    `PUT /menu/people/{person}`, `MenuForPerson`, `MenuForPersonChange`),
    any person of the home (`not_found` for anyone else): the items an
    administrator turned on for them (`shown`), which wins over everyone's
    setting and their presets, and those turned off for them (`hidden`). An
    id is in one list only, `settings` in neither (`invalid`); `PUT`
    replaces both, and both empty give the person what everyone's setting
    and their presets give. `GET` adds what the person's menu then leaves
    out (`left_out`, as below), so that a page can say where each item's
    state comes from.
- **What a menu may hold.** An item is left out of a person's menu when an
  administrator turned it off for them, or when everyone's setting or a
  preset of theirs hides it and no administrator turned it on for them: the
  most specific wins. `Menu.left_out` lists each such item once with its
  reason (`by`): `person` (turned off for them), `preset` (with `preset`,
  the first preset of theirs that hides it, in the order they were made),
  or `everyone`; when several hold, the first in that order is given. Its
  entries come in that order too: those turned off for them, those each
  preset hides in the order the presets were made, those left out for
  everyone, each in its list's order. The person's own choice, on every
  screen and on each kind, only hides more and orders: they cannot bring
  back what is left out. Settings is never left out. `Menu.not_shown` says
  what administrators leave out: `menu` exactly the ids of `left_out`,
  `settings` the Settings sections and `home_screen` the home screen's tools
  their presets hide; `Menu.presets` names the presets that hold for them
  with what each hides, so that a page can say "Hidden by Simple". The
  items the person hides themselves are in `hidden` and `screens`, not in
  `not_shown`.
- **The ids** are the web UI's: main menu items `homes`, `home`, `lists`,
  `calendar`, `plan`, `energy`, `places`, `automation`, `devices`,
  `notifications`, `chat`, `people`, `building`, `settings`, in the standard
  order; Settings sections by the last part of their address
  (`/settings/technical`: `technical`; the home's networks are
  `networks`). The core checks only their shape (a–z, 0–9 and `_`,
  starting with a letter, at most 32 characters) and keeps each once; an
  id the UI no longer has is ignored.
  `settings` in the main menu and `menu` in Settings (where a person sets
  their menu) are always shown and refused in any list that hides
  (`invalid`); `settings` may stand anywhere in an order.
- **Chat in the place of Notifications.** `chat` shows only while chat is on
  in the home. For a person who has chat (`Session.chat`: their
  `Rights.chat` is not `none`) it stands in the place of `notifications`,
  there and on the phone's bar (in the menu's order, where Notifications
  stood), and
  their notifications are the first row of Chat
  ([chat](#chat-kept-in-homesm)); for anyone else, and with chat off, the
  menu has `notifications` as before. Each is hidden, ordered and left out
  by its own id. With chat
  off, Settings › Chat still offers each person saving their conversations
  and erasing their messages in a home that keeps a chat file.
- **Open pages follow:** the topic `menu` carries the asker's `Menu` as
  `GET /menu` answers it in the connection's home, and again whenever it
  may have changed: to every page of the person, in every home they belong
  to, for their own choice; to every person of the home for everyone's
  setting, a preset, or groups and who is in them; to the person for what
  administrators turn on or off for them.
- **The record of changes:** `menu_preset.added`, `menu_preset.changed`
  (undone like any change) and `menu_preset.removed` (not undone), subject
  `menu_preset`, the version its `name`, `menu`, `settings`, `home_screen`,
  `groups` and `people`; `menu_everyone.changed`, subject `menu_everyone`
  with the home's id, the version its `hidden`; `menu_person.changed`,
  subject `menu_person` with the home's id and the person's
  (`p_home/u_amy`), the version its `shown` and `hidden`. Both are undone
  like any change, by administrators; before the first change, a home's
  and a person's lists are empty. A person's own menu is not in the record:
  folding it or moving an item is a tap, as frequent as opening a page.
- **Several homes:** presets, everyone's setting and each person's are
  kept as groups are, the installation's in a household and each home's in
  a building; a person's own menu is theirs everywhere. A group or a person
  removed is taken out of every preset given to them; a person's settings
  in a home go with the person, and in a building when their membership
  there ends. A backup of the installation carries all of it; a home's
  package holds none of it, and restoring one home leaves it as it is.
- **Limits:** 20 presets in a home; a name of 1–40 characters; each list
  at most 32 ids: a person's hidden items and their order, for every screen
  and for each of the three kinds, a preset's menu items and its sections,
  the items left out for everyone, and those turned on and off for one
  person; a preset given to at most the home's 32 groups and 100 people;
  settings for one person for any person of the home.

## Quiet hours

A home's **quiet hours** are the hours in which what its rules, routines and
scenes send goes out quieter: lights come on and are set dimmer and warmer,
speakers play softer, notifications arrive silently. `GET /quiet-hours`
answers them (`QuietHours`) to anyone who signs in to the home, with
whether they are on now (`in_effect`) and the next moment they begin or end
(`next_change`); `PUT /quiet-hours` sets every setting at once
(`QuietHoursSettings`), by an administrator of the home. A home that never
set them has the defaults, switched off.

- **When:** switched on (`on`), from `from` until `until`, times of day in
  the home's time zone; `until` earlier than `from` ends the next day (22:00
  until 07:00). `days` are the days they start on, every day when empty: a
  night that starts on Friday ends on Saturday morning. The times follow
  the clock when it changes for summer time: a night over the change is an
  hour longer or shorter, and a time the clocks skip is reached when they
  skip it.
- **Where:** in the whole home, or in the `places` chosen, each with the
  places inside it. A device without a room is in the whole home only. A
  place that is removed is left out.
- **What changes**, while they are on, of a command a rule, a routine or a
  scene sends to a part in a quiet place (`Cause.by` `rule`, `routine` or
  `scene`), in a run its trigger or another automation started, and of a
  command of Room Lighting's ([below](#room-lighting)):
  - a light's `level.set_level` is capped at `light_level` (20 % by
    default), never below the part's own lowest level;
  - a light's `onoff.turn_on`, when it has a level and its last level is
    brighter than `light_level` or not known, is preceded by `set_level` at
    `light_level`, so that it does not come back at its last 100 %: a
    module that switches a light on with a level (WLED, Hue, Shelly,
    ESPHome) turns it on at that level, and the `turn_on` after it switches
    on one whose module sets the level without switching on (Zigbee);
  - with `warm_light` (on by default), a light's
    `color_temperature.set_color_temperature` is capped at 2700 K, or at
    the part's warmest when that is cooler;
  - `volume.set_volume` is capped at `volume` (20 % by default).

  The command is changed only on its way out: the rule or routine stays as
  it is. Its operation says what was changed (`Operation.quiet_hours`, a
  `QuietHoursChange`: `{"value": "level", "asked": 100, "sent": 20}`; a light
  turned on has no `asked`), and so do the run's trace and the activity
  entry of the command (`data.quiet_hours`): "Dimmed for quiet hours: 100 %
  → 20 %".
- **What never changes:** a person's own command (from the UI, a token, an
  AI assistant), and what a person runs by hand: a scene they apply, a
  routine they run, a rule they run now, a notification's button that runs a
  routine, and the routines that run in turn (the run started with the cause
  `person`); a module's command and the core's; parts of the kinds `siren` and
  `alarm` and the protected kinds; every other command (turning off, a
  colour, a lock, a valve's level); and the commands and notifications of a
  rule that ignores quiet hours: one marked so (`"quiet_hours": "ignore"`,
  [rules](rules.md#rules)), or one whose triggers watch smoke, carbon
  monoxide, a water leak, an alarm panel or a siren, which answers safety,
  with the routines and scenes it runs.
- **Notifications:** with `silent_notifications` (on by default) a rule's
  notification during quiet hours arrives with the importance `low` unless
  it is `high`: no sound in the browser, quiet on the channels outside
  HomeSM that know importance. A notification of the core itself is not
  changed.
- **At the start:** with `dim_at_start` (off by default), at the moment
  quiet hours begin the core sets each light in a quiet place that is on
  brighter than `light_level` to it, and each speaker louder than `volume`
  to it, with the cause `{by: system, id: quiet_hours}`. That moment is an
  exact timer, set again when the settings or the time zone change; when
  the core starts within quiet hours, it waits for the next start.
- **Rules read them** with `quiet_hours()`, true while they are on
  whatever places they apply to; `becomes_true` on it fires when they begin
  ([rules](rules.md#operations-and-functions)). Setting them works out such
  rules again at once.
- **Kept** in `home.db` by home, a document with a format number; in the
  record of changes as `quiet_hours.changed`, subject `quiet_hours` with the
  home's id, undone like any change; in the home's backups. A home removed
  takes them with it.
- **Limits:** 50 places; 7 days; levels and volumes in whole percent from 0
  to 100; `from` and `until` different times.

## Adaptive Lighting

**Adaptive Lighting** lets white lights follow the sun's colour through the
day by themselves: warm at sunrise, cooler towards the middle of the day,
warm again by sunset and through the night, and, when chosen, dimmer
through the evening. `GET /adaptive-lighting` answers it
(`AdaptiveLighting`) to anyone who signs in to the home: the settings, the
colour and level of this moment and when they next change (`now`), and each
light that follows, with what of it follows and what is paused (`lights`);
`PUT /adaptive-lighting` sets every setting at once
(`AdaptiveLightingSettings`), by a person with `configure` for the home. A
home that never set it has the defaults, with no light following.

- **Which lights:** the lights in the `places` chosen (rooms, floors or
  zones, each with the places inside it) and the single `lights` chosen (a
  device and its part), except those in `except`. A part follows when its
  kind is `light` (its own or its device's) and it has `color_temperature`
  or `color`, or `level` while brightness follows. A light in a chosen place
  that is also chosen alone follows once. A place or a device that is
  removed is left out.
- **The colour of the day.** From sunrise to sunset the colour goes from
  `warmest` (2200 K by default) up to `coolest` (5000 K) at the middle of the
  day and back down, along a half sine over the day's length, so it changes
  fastest after sunrise and before sunset; from sunset to sunrise it is
  `warmest`. With `brightness` (off by default) the level is 100 % through
  the day and goes down from sunset to `lowest_level` (30 % by default) at
  the middle of the night, along a half sine over the night, and back up to
  100 % by sunrise. Sunrise and sunset are those of the `sun` triggers, from
  the home's location ([rules](rules.md#when-triggers)); where the sun stays
  up all day the colour is `coolest` and the level 100 %, where it stays down
  `warmest` and `lowest_level`. Without the home's location nothing follows,
  and the answer says so (`needs_location`, and no `now`).
- **In steps, at exact moments.** The colour moves in steps of 100 K and the
  level in steps of 5 %. The core works out the moment of the next step and
  sets one timer for it, at least 60 s after the step before. At a step,
  each light that follows, is on, is not paused and can be reached is sent
  what changed for it, with a transition of 5 s where the part fades
  (`level`'s feature `transition`), as commands with the cause `{by: system,
  id: adaptive_lighting}`. A light that is off is sent nothing until it is
  turned on. The steps are not written to the activity log: one entry per
  light every few minutes would bury what people did. The colour stays in
  the light's history.
- **Each light's own range.** A light with `color_temperature` is sent the
  colour within its own limits (`kelvin`'s `min` and `max`); a light with
  only `color` is sent the white of that colour temperature, as an `xy`
  colour on the line of white light; a light with neither follows only its
  level, while brightness follows.
- **When a light is turned on** through HomeSM, by anyone (`onoff.turn_on`,
  `onoff.toggle` while it is off, `level.set_level` while it is off), the
  core first sends it the colour of the moment, and with brightness the
  level unless the command sets its own, with the command's own cause, as
  quiet hours send their level first ([above](#quiet-hours)): a light whose
  module sets the colour while it is off comes on in that colour. When a light reports that it is on
  (through HomeSM, or at the light: its switch, its remote, its own app)
  with another colour or level than the moment's, the core sends them at
  once; a light whose module cannot set its colour while it is off, or one
  turned on outside HomeSM, shows its old colour for that moment.
- **A colour set by anything else pauses it.** A colour command to a light
  that follows (`color_temperature.set_color_temperature`,
  `color.set_color`) from a person, a rule, a routine, a scene or a mood,
  and a colour the light reports that Adaptive Lighting did not send (its
  remote, its own app), pause its colour until the light is turned off;
  while brightness follows, a level set the same way pauses its level.
  Turning the light on alone pauses nothing. A reading within 50 K of what
  Adaptive Lighting sent last (0.01 of `x` and `y` for a colour, 2 % for a
  level), or one that comes within 5 s of a command of its own to the part,
  is its own. Each light's
  `paused` lists what is paused; `POST /adaptive-lighting/resume` with a
  device and its part, by a person who may control it, ends the pause at
  once and sends the light the colour (and level) of the moment if it is
  on. Pauses are kept in `state.db`, so a restart keeps them; a light that
  is off when the core starts has none.
- **Quiet hours.** During the home's quiet hours, in a place they apply to,
  the colour of the moment is no cooler than warm white (with `warm_light`:
  2700 K, or the part's warmest) and the level no brighter than the quiet
  level, as for a rule; the moments quiet hours begin and end are steps. A
  person's own command still goes as it was asked: what quiet hours limit
  is only what Adaptive Lighting sends.
- **Moods and scenes** set colours and levels, so a mood applied pauses the
  colour of its lights, and while brightness follows their level, until
  they are turned off ([rules](rules.md#scenes)).
- **Kept** in `home.db` by home, a document with a format number; in the
  record of changes as `adaptive_lighting.changed`, subject
  `adaptive_lighting` with the home's id, undone like any change; in the
  home's backups. A home removed takes it with it. A device's uses
  (`/devices/{id}/uses`) list it (`adaptive_lighting`) where it names one of
  the device's parts alone or as an exception.
- **The topic** `adaptive_lighting` on the event connection carries the
  answer of `GET /adaptive-lighting`, then the whole of it again whenever it
  changes: its settings, a step, a pause.
- **Limits:** 50 places, 200 lights and 200 exceptions; `warmest` from
  1,500 K and at least 100 K warmer than `coolest`, which is at most
  10,000 K; `lowest_level` a whole percent from 1 to 100; steps at least
  60 s apart.

## Room Lighting

**Room Lighting** runs a room's lights from its motion and presence sensors,
set up on one screen with no rule to write: the lights come on when someone
comes in and it is dark, at the level of the time of day, stay on while
someone is there, go off once the room has been empty for a while, and a
change by hand holds them as a person left them. A room or a zone has at
most one. `GET /room-lighting` answers the home's (`RoomLighting`), those
of the rooms the asker may see; `GET`, `PUT` and `DELETE
/room-lighting/{id}` read, set and remove one room's, setting and
removing by a person with `configure` for the room; `GET
/room-lighting/{id}/runs` answers what it did, newest first
(`RoomLightingRun`).

- **What it uses:** `lights`, 1 to 50 parts with `onoff` (lights, or a plug
  with a lamp on it), and `sensors`, 1 to 20 parts with `occupancy`, of the
  home. A sensor `turns_on` the lights (motion; the default), or with
  `turns_on: false` only keeps them on while it sees someone (a presence
  sensor by radar in a bedroom); at least one turns them on. A sensor with
  no reading (`unknown`, `unavailable`) sees no one; a `stale` one counts
  as it was. While no sensor has a reading, the room counts as empty since
  the core started.
- **When it turns them on:** when a sensor that turns them on starts to see
  someone (from no one to someone), while none of the lights is on, the
  room is not held, and it is dark: below `dark.below` lux on the `dark`
  sensor (a part with `illuminance_measurement`), when one is given and has
  a reading. It turns them on at the level of the period of the day: to
  each light with `level`, `set_level` and then `turn_on`; to the others,
  `turn_on`. A light that follows Adaptive Lighting's brightness is only
  turned on, and comes on at the level Adaptive Lighting gives it
  ([above](#adaptive-lighting)); every light that follows its colour comes
  on in it.
- **The time of day:** `periods`, 1 to 4, each with a `name` (`morning`,
  `day`, `evening` or `night`, each once), the time of day it begins
  (`from`, in the home's time zone, each time once) and its `level` (1 to
  100 %), or `stay_off`: in that period the lights are not turned on (a
  bedroom at night). A period lasts until the next begins. When one
  begins, the lights that are on in a room that is not held take its level
  (except those that follow Adaptive Lighting's brightness); a period that
  stays off leaves them as they are. A home mode (Night, Away) may later
  choose the period as well as the time of day.
- **When it turns them off:** once every sensor has seen no one for
  `off_after` (5 minutes by default, 1 minute to 4 hours), counted from
  when the last of them stopped seeing someone, or from when the lights
  came on if that is later: `turn_off` to each light that is on. A
  presence sensor that sees someone sitting still keeps them on, and so
  does a hold.
- **A change by hand holds it.** When one of the lights is turned on or
  off, or its level is set, by hand (by a person through HomeSM, by a
  scene, routine or rule a person ran by hand, or at the light: its switch,
  its remote, its own app), Room Lighting leaves the lights as they are: it
  does not turn them on, change their level or turn them off. The hold
  lasts at least `hold` (30 minutes by default, at most 8 hours; `PT0S`
  never holds) from the last change by hand, and then until the room has
  been empty for `off_after`: lights still on are turned off then, and
  lights a person turned off stay off until someone comes in again. A
  command of a rule, a routine or a scene that its trigger started is not
  by hand; neither is a change the light reports within 5 s of a command
  HomeSM sent it, nor one it reports in the first 2 minutes after the core
  starts, while the modules report. `POST /room-lighting/{id}/release`,
  by a person who may control the room, ends a hold at once.
- **Exact timers, nothing polled.** The core keeps one timer per room, for
  the next of: the lights going off, a hold ending, a period beginning. It
  is set again when one of the room's sensors or lights changes, and when
  the settings, the time zone or the clock change. A moment that passed
  while the core was stopped comes as soon as it starts, except that
  nothing is turned off in the first 2 minutes after a start.
- **What it sends** goes through the one command path with the cause
  `{by: system, id: room_lighting/<place>, parent: <run>}`: the activity log
  names it, quiet hours hold it back as they hold back a rule's
  ([above](#quiet-hours)), and Adaptive Lighting gives a light it turns on
  its colour first.
- **What it did:** each time it turns the lights on, off or to a period's
  level, takes a hold, ends a hold of lights a person turned off, or does
  not turn them on though a sensor saw someone (bright enough, or a period
  that stays off), it keeps a run (`RoomLightingRun`) with why: `what`
  (`turned_on`, `turned_off`, `level`, `held`, `released`, `not_on`),
  `because` (`motion`, `nobody`, `period`, `by_hand`, `bright`,
  `stays_off`), the sensor that saw someone, the light changed by hand and
  the earliest the hold ends, the period and its level, the light level
  and its limit, how long the room had been empty, and each light's
  outcome. The same in a row is counted (`times`) rather than listed
  again. A light's activity entry names Room Lighting as the cause and
  opens the run. The last 20 runs of each room are kept in `state.db` with
  its hold, so a restart keeps them.
- **Its state** (`RoomLighting.state`): whether someone is there, whether a
  light is on, the period now, a hold and the earliest it ends
  (`held_until`), the next moment it acts and what it does then (`next`),
  and the sensors and lights that cannot be reached (`unreachable`).
- **Kept** in `home.db` by room, a document with a format number; in the
  record of changes as `room_lighting.changed` (with no version before for
  a new one) and `room_lighting.removed`, subject `room_lighting` with the
  room's id, undone like any change; in the home's backups. A room removed
  takes it with it. A device removed is left out of it; one whose lights or
  sensors are all gone does nothing until it is set again. A device's uses
  (`/devices/{id}/uses`) list it (`room_lighting`, the room's id) at
  `/lights/<n>`, `/sensors/<n>` or `/dark`.
- **The topic** `room_lighting` on the event connection carries the answer
  of `GET /room-lighting`, then the whole of it again whenever it changes:
  a room's settings, one of its sensors or lights, a hold, a run.
- **Limits:** one per room or zone, 200 in a home; 50 lights and 20
  sensors each; 4 periods; `off_after` from 1 minute to 4 hours, `hold` at
  most 8 hours, `dark.below` from 1 to 100,000 lux; 20 runs kept per room.

## The home's mode

A home is in one of four modes at a time: **Home**, **Away**, **Night**
and **Holiday** (`Household.home_mode`, [architecture.md,
A48](../architecture.md#the-main-decisions)). It is one switch every rule
can use: rules start when it changes, read it and set it
([rules](rules.md#when-triggers)), and the home screen shows it, where a
person changes it. The four are fixed: a person does not add, rename or
remove a mode, and a home that follows another state of its own (guests
staying, a party) keeps it in a helper, a switch or a choice. A later
format may add a mode to the four; none of these changes its meaning.

- **By itself.** HomeSM works out the home's own mode (`automatic`) from
  what it knows, in this order: Holiday while the home is
  [on holiday](#people-and-presence); Away while nobody who lives here is
  home, at least one of them being known; Night while someone is home and
  everyone at home is asleep, or during the home's
  [quiet hours](#quiet-hours); Home otherwise. A home with nobody whose
  presence is known is never Away by itself. `home_mode_settings` turn off
  what a home does not want, each on by default: `away_when_empty`,
  `night_with_quiet_hours`, `night_when_asleep`; with all three off the
  mode changes by itself only for a holiday. They are set with
  `PATCH /presence`, by a person who may configure the home.
- **By hand and by rules.** A person who sees the household and may
  control the home chooses Home, Away or Night (`PUT /presence/home-mode`);
  a rule's or routine's step `set_home_mode` does the same. Holiday is the
  holiday itself: it is chosen by setting one, with its days, by a person
  who may configure the home (`holiday`), and it ends with the holiday.
- **Which wins: the later change.** A mode chosen by hand or by a rule
  holds until the mode HomeSM works out by itself next changes; then the
  home's mode follows that one again. While the home is on holiday its
  mode is Holiday: another mode chosen by hand is refused
  (`409 conflict`) until the holiday ends, and a rule's step changes
  nothing (its result is `on_holiday`). So Night chosen at 21:00 holds
  when quiet hours begin at 22:00 and ends with them at 07:00; Away chosen
  while still at home becomes the home's own when the last one leaves, and
  the first one back makes it Home.
- **What it says** (`HomeModeState`): `mode`, `since`, `automatic` and
  `by`, who chose it (`manual` with the `person`, `rule` with the
  document's `id`), left out when HomeSM set it by itself. It is part of
  the household: the people who live here and administrators see it, a
  visitor does not; `home_mode_settings` only those who may configure the
  home.
- **Changes** are activity entries `presence`
  (`{"home_mode": "night", "place": "p_home"}`) with their cause: the
  person, the rule, or none when HomeSM changed it by itself. The topic
  `presence` brings the household again. A home's first mode, when the
  core first works one out, is not a change: no rule starts on it and no
  entry is written.
- **Kept.** The settings in `home.db` by home (`home_mode`, a document
  with a format number), in the household's version of the record of
  changes (`presence.changed`) and undone with it, in backups and in the
  home's package; the mode, when it changed and who chose it in
  `state.db` with the household's state, so that a restart keeps a mode
  chosen by hand. When the core starts it works out the home's own mode
  again, and follows it when it changed while the core was stopped. The
  moments quiet hours begin and end are exact timers of presence's own,
  set again when quiet hours, the settings or the time zone change.

## Hunches

A **hunch** is a rule HomeSM suggests from the home's habits, found in
the activity history it keeps anyway ([architecture.md,
A49](../architecture.md#the-main-decisions)): "The porch light is still
on; it is usually off by 23:10. Turn it off?", "Soon after Amy comes home
after dark, the hall light is turned on: make it a rule?". They are worked
out on the home's machine, by counting, with no AI. `GET /hunches` answers them
(`Hunches`) to a person who may configure the home, as the rules they
would become are theirs; the topic `hunches` brings the same object again
whenever it changes.

- **When.** Once a night, at 03:30 in the home's time zone, an exact
  timer per home; at start, when the last night's was missed; and when a
  person asks (`POST /hunches/look`, at most once a minute). The writer
  thread reads the home's activity of the last 14 days, within the days
  history keeps (10 by default), at most 100,000 entries, and the surest
  20 are kept, in `state.db`.
- **What counts.** Only what people did themselves: commands with no
  arguments that a person sent (from a screen, a token or an AI assistant)
  and that were not refused, arrivals, and lights going on and off. What a
  rule does is a rule's already, and locks, alarms and the protected kinds
  are never suggested.
- **What it looks for.**
  - **The same command at about the same time** (`daily`): on at least 5
    days, and on at least 70 % of the days looked at, within 30 minutes
    either side of its usual time (`at`); on weekdays only (`days`) when
    every one of them was a weekday. Its rule: at that time, rounded to 5
    minutes, on those days, the command.
  - **A command soon after coming home** (`after_arrival`): within 10
    minutes after the same person (`person`) came home, after at least 4
    of their arrivals and 70 % of them; or after dark (`after_dark`, the
    sun down at the home's location), after 70 % of at least 4 arrivals in
    the dark and at most 30 % of those in daylight. Its rule: when that
    person arrives, after dark if so, the command.
  - **A light left on** (`left_on`): a light usually off by a time at
    night (`at`), by when it was off on at least 80 % of at least 5
    evenings it was on, from 18:00 until 04:00. It is a watch until then:
    30 minutes after that time (`check_at`, rounded up to 5 minutes, an
    exact timer each night) the core looks once whether the light is still
    on, and only then is it a hunch (`since`); it goes when the light goes
    off. Its rule: at that time, if the light is on, turn it off.
- **How sure** (`seen` of `of`): on how many of the days, arrivals or
  evenings looked at it was so. The surest come first.
- **What a person does with one** (`POST /hunches/{id}/answer`): turn it
  off now, for a light left on (the person's own command); make it a rule,
  which opens the rule editor with `rule`, a document ready to save, and
  saving it answers `made`; not now (`not_now`), hidden for 7 days; never
  for this one (`never`). The answers are kept in `home.db` by home and by
  the habit, which stays the same from night to night ("never" for the
  hall light turned on at about 07:00 holds whatever minute it moves to),
  at most 500 a home, the oldest "not now" going first. `PATCH /hunches`
  with `on: false` turns them off for the whole home.
- **Never leaves the home's machine.** The history read, the hunches and
  the answers are the home's own files; none of it is in the record of
  changes, an export or a home's package, and nothing is sent anywhere.
- **Limits:** 14 days read, 100,000 entries, 500 commands and 500
  arrivals followed, 200 times of one command, 50 lights; 20 hunches
  kept, 500 answers; once a night and at most once a minute by hand; "not
  now" for 7 days.

## Often used now

What each person uses most at each part of the day, for the home
screen's row "Often used now" (`Screen.often_used`). It is worked out in
the hunches' nightly pass, from the same read of the activity history
([above](#hunches)), and nothing works on it by day. `GET
/people/{id}/often-used` answers it (`OftenUsed`) to the person, or an
administrator; the screen reads it once a page load and changes part of
the day itself.

- **What counts:** every command a person sent to a part of a device
  (from a screen, a token or an AI assistant) that was not refused,
  whatever its arguments; commands to one part within two minutes of each
  other are one use (a slider dragged, a button tapped twice). What rules
  do does not count.
- **The parts of the day**, in the home's time zone: morning from 06:00,
  afternoon from 12:00, evening from 18:00, night from 22:00 until 06:00.
  Each keeps the 10 parts used most there (`uses`), used at least 3
  times, the most used first; a device the asker's home no longer has is
  left out.
- **Days of activity** (`days`): on how many days the person sent a
  command, counted from night to night (a day once) up to 14, when the
  home screen offers the row; history keeps fewer days than that by
  default, so the count is kept with the rest.
- **Kept** in `state.db` with the home's hunches, for the people of the
  home, at most 200, 500 parts followed per person; none of it leaves
  the home's machine, and none is in the record of changes, an export or a
  home's package.

## Helpers over a stretch of time

Two helpers look back over a stretch of time: this hour, today, this week
(from Monday), this month or this year in the home's time zone (`period`),
or the last so long, a minute to 31 days (`duration`, `PT24H`: the last 24
hours). Each reads one value (`inputs`, exactly one).

- **Time in a state** (`state_time`): how long the value was in one of
  `states` (`true` or `false` for a value that is true or false, else
  options of the value, up to 10) over the stretch. Its part has the
  capability [`state_time`](capabilities.md#the-catalogue): `time` (seconds),
  `share` (the percentage of the stretch so far) and `count` (the times it
  came into one of the states within the stretch; a value that was already
  in one when the stretch began is not counted again). A value with no
  reading is in none of them. "How long the heating ran today", "how often
  the front door opened this week".
- **Statistics** (`statistics`): the `statistic` of a number's readings over
  the stretch: `mean`, `median` (the middle one), `min`, `max`, `spread`
  (how far they stray from their mean, the standard deviation) or `change`
  (the last less the first), by the same arithmetic as a rule's `history`
  expression ([rules](rules.md#reading-the-home)). Its part has the input's
  capability and value, in its unit, and has no reading while the stretch
  has none.

What a helper needs of its stretch is read once from the history files
when it starts or its settings change (as far back as history is kept: 10
days unless the home keeps it longer), and is then kept in memory from the
readings as they arrive. History stores a value with statistics, or one
that changes periodically, thinned to one reading every 10 seconds or at a
change of 5 % ([Storage](../architecture.md#storage)), and the helper keeps
the live readings of such a value as history keeps them: for good every 10
seconds, or when one moved by 5 % of the one before it and by its smallest
step (a spike of a few seconds is kept), one that moved less only as the
newest, in the place of the newest before it, so
its figure weighs stored and live readings alike. It keeps at most 2,048 stretches in a state, the two oldest
then kept as one, and at most 4,096 readings, every other one then let go
and later readings closer together than twice the gap so far kept as one.
It is worked out again when its input changes, at the exact moment the
stretch moves past what it holds, when a period begins, and, while time in
a state grows, at each full minute. It never polls and reads no file again.
A live value (`live` in the catalogue) has no history, and is refused.

## Workdays and holidays

A helper of the type `workday` says whether today and tomorrow are workdays
at the home: a working day of the week (`workdays`; when left out, every day
but its holiday area's weekend, so Monday to Friday in most countries and
Sunday to Thursday in Egypt) that is no day off of its holiday area, with days of the home's
own: `days_off` (a bridge day, a town's own holiday) are no workday,
`days_on` (a Saturday worked) are one whatever else holds, at most 100 of
each and a day in one of them only. Its area is its own `country` (ISO
3166-1) and `region` (an area of it: `DE-BY`, `DE-BY:09761`, or an older code
such as `BY`) when they are set, else the home's holiday area; a half day is
a workday, and a weekend day a decree makes a workday (a transfer) is one.
Its part has the capability [`workday`](capabilities.md#the-catalogue):
`today` and `tomorrow` (true or false), `holiday` (today's holidays, empty on
other days; several joined with ", ", in the home's language), `next_holiday`
and `next_holiday_on` (the next one after today, as the start of its day).
Rules read them as any value: a condition `[Workday].workday.today == true`,
or a time trigger at 06:30 with the condition that today is one. They change
at the home's midnight, on an exact timer, and when the home's holidays are
set.

The holidays are data ([holidays](holidays.md)), of 241 countries and
territories, built into the release. A day counts as a day off when its kind
is one the area counts (public days by default; bank holidays too in the
United Kingdom; a group's own, such as Florida's state offices) and it is
not suspended (a suspended holiday is worked). A day off
on a weekend moves where the law moves it; the day it moves to is a day of
its own ("Boxing Day (substitute day)").

**The home's holidays.** A home has one holiday area and up to 4 more; the
first is the one that counts, the others show on the calendar. Before an
administrator chooses, the home's area is the country its time zone is in;
a home whose zone names no country (`UTC`) has none, and no holidays.
Each person may set an area of their own, such as the region they work in.
Each setting holds the kinds that count as days off; when none are set, the
first area's defaults hold. And each says whether the school holidays of its
areas are taken in (`school`, off at first): then they show on the calendar,
and are a day type for rules, alarms and repeats.

- `GET /holidays?lang=` lists the countries known, each with its name, the
  days of its weekend, its areas (an ISO 3166-2 code, a code or a group below
  it, the older codes as `aliases`, a name in the reader's language, a weekend
  where it has its own), the day its data was last
  changed, and where its school holidays are known, their areas, their day
  and the last day OpenHolidays' periods cover (`school`).
- `GET /holidays/{country}?year=&region=&kinds=&lang=` gives a country's
  holidays in a year (this year at the home when left out, 1990 to 2100), of
  an area of it when asked, in date order: each with its date, id, name in
  the reader's language, whether it is a day off (by the area's defaults or
  the `kinds` asked), its kind, the area that names it, and where it has
  them a half day's time, whose offices close, a suspension, an estimate,
  the day it moved from, a note and its source. An unknown country is
  `404`, an area it does not have `422`.
- `GET /holidays/settings` gives the home's setting and the signed-in
  person's own, each with the defaults of its first area, and the country
  of the home's time zone.
- `PUT /holidays/settings/home` sets the home's areas, kinds and `school`
  (administrators): `areas` left out is the country of the time zone again,
  and an empty list is no holidays. `PUT /holidays/settings/me` sets the
  person's own, one area, and after it an area of school holidays alone, and
  with neither areas nor kinds the home's hold for them again. Each is recorded as
  `holidays.changed`; a change of the home's own areas is undone like any
  change, while the home's first choice (over its time zone's country) and
  a person's own keep no versions. An area after the first may be one that
  only a country's school holidays name (a school type: `DE-MV:bbs`).
- `POST /holidays/settings/home/locate` suggests the home's area from one
  reverse look-up of its location (administrators, only when address
  search is on, one a second with the address search): the place the
  look-up named and the deepest area whose names match it. Nothing is kept
  ([holidays](holidays.md#how-a-home-uses-it)).
- `GET /holidays/school/{country}?from=&to=&region=&lang=` gives a
  country's school holidays from one day to another (at most 400
  days and 500 periods), of an area of them and the areas above it when
  asked: each period's first and last day, the area that names it, its
  name, whether it is an estimate until the school confirms it, and its
  source; and the last day OpenHolidays' periods cover (`ahead`). It does not
  ask whether the home takes them in. A country whose school holidays are not
  known is `404`.
- `GET /holidays/own.toml` gives the household's own days, the workday
  helpers' days taken off, as days of a holidays file
  ([holidays](holidays.md#the-source-file)).

**Day types in schedules and triggers.** A weekly schedule (a helper of
the type `schedule`) may have a variant per day type (`variants`, at most
7, each a `day_type` and its own `weekly` periods): on a day one of those
types holds for the home, the most specific in the order of
[day types](rules.md#day-types), its periods replace the helper's
`weekly` ("on public holidays 08:00 to 22:00"). A `time` trigger's
`days` takes day types beside the days of the week
([rules](rules.md#calendars-in-rules)).

## Calendars

HomeSM keeps one stream of time items from every calendar a home has:
calendars kept in HomeSM, calendars synced with an account or read from a
link, and holiday layers. A view is a lens over that stream: the Calendar
tab, a card, a wall panel, a rule, an assistant and a phone's calendar app
read the same items, each at the level its person may see.

| `source` | What it is | Where its events live |
|---|---|---|
| `homesm` | a calendar kept in HomeSM: the family's, the bins', a person's own | `home.db`, with the module `calendars`, which has no process |
| `link` | a calendar read from its shared iCalendar address (Outlook's published calendar, a school's, the bins') | the module `calsync` |
| `google`, `microsoft`, `caldav` | a calendar of a Google, Microsoft (personal) or CalDAV account (iCloud, Nextcloud, Fastmail, Synology, mailbox.org, Radicale), synced both ways | the module `calsync` (its own `private/calsync.db`, in no backup) |
| `holidays` | a holiday layer of one area (`holidays:GB-SCT`), switched on and off like any calendar, named by its area in the reader's language (a school type, `DE-MV:bbs`, by the school holidays' name for it after its region: "Mecklenburg-Western Pomerania · Vocational Schools"): its days, and, where the setting takes school holidays in, its school holidays as one item a period (`school_` and its first day) on the school layer: a school type the setting names (`holidays:DE-MV:bbs`) holds every period of its school holidays, its region's too, and the region's layer then holds the public days alone, so that each is shown or hidden on its own; a region the setting names with no school type of its own (DE-BY) has them on a school layer of its own, `holidays:DE-BY:school_holidays` (`school`, `area` its region's, "School holidays · Bavaria"), listed right after its region's, where school holidays are known for it, and its region's layer holds the public days alone too | HomeSM's holiday data |

A calendar of the first four sources is a device of its module, with one
part, `main`, with the capability [`calendar`](capabilities.md#the-catalogue):
the values `event`, `next_event`, `next_starts` and `today`, and the events
`started`, `ended` and `soon` and, where the calendar declares `track`,
`added`, `changed`, `removed` and `reminder`, which rules start from. The core
makes every calendar's values and events alike, from its index (below), at
their exact moments. A calendar is renamed, put in a room, hidden and
removed as a device; removing one kept in HomeSM removes its events.

### Owners, levels and rights

- **Every calendar has an owner** (`owner`): the home, or one person with
  a sign-in. A person may link their own Google, Microsoft or CalDAV
  account, and make a personal calendar kept in HomeSM, without the right
  to configure the home, and owns what they link or make. A person without
  a sign-in owns no calendar: a member of Hosts makes a child's calendar
  as its owner, with the child in its `people`, so the child's events are
  the child's and the calendar's levels and grants are the Host's to set.
  Such a calendar, made for someone else, starts seen whole by the home's
  Hosts and at the home's `personal_level` by everyone else.
  A calendar of someone else's account that the linking person sees (one
  shared with them) starts as seen by them alone ("only me":
  `levels.others` `hidden`).
- **A home calendar** keeps a device's rights: those who see it read its
  events, those who control it change them, those who configure it set
  `soon`, its colour and its levels.
- **A personal calendar** is its owner's: others have only what the owner
  grants, a level to see it at and `edit` (add and change its events) for
  people or groups who see it at `full`. Its owner is the only one who sees
  it whole, administrators included; device Control over it is its owner's
  and its `edit` grants', never the home's device rights.
- **A calendar exists for a person exactly when they see it at `busy` or
  above** (for an AI assistant's connection or a model, also only with
  the calendar's `ai` on), administrators included. Below that its device,
  values, history, activity entries, cards and topics do not exist for
  them: every route and tool answers as for an unknown device or calendar
  (`not_found`, "no such device"), and `GET /calendars` leaves it out,
  home calendar or personal.
- **Levels** (`levels`): `full`, `titles` (the title, the time and the
  place), `busy` (the time alone) or `hidden`, for everyone else
  (`others`), and per person or group; a person's own level wins over
  their groups', the most of their groups' wins among them. A calendar's
  owner sees it whole, and so do the people it is for (`people`: a
  child's calendar's child) unless its levels give that person a level of
  their own. A personal
  calendar shows others `busy` until its owner shares more (the home's
  `personal_level`, `GET /calendar/settings`). A level given to a person
  without a sign-in is in effect given to the administrators, who may give
  that person a sign-in.
- **Per item** the level is the calendar's for the asker, capped by the
  event's `private` flag: a private event is `busy` at most for everyone
  but its owners: a personal calendar's owner; in a home calendar the
  event's creator and its people. An iCalendar `CLASS` other than `PUBLIC`
  (or one HomeSM does not know), Google's `visibility`, Graph's
  `sensitivity` and CalDAV's `X-CALENDARSERVER-ACCESS` make an event
  private.
- **An event its asker sees below `full` is never changed**, on every path:
  the API, CalDAV, and the capability's commands (`POST
  /devices/{id}/command`, MCP's `send_command`, rules). A command names it
  by its id and is refused (`forbidden`); one that finds an event by its
  title (`remove_event` without `event`, `change_event`'s `find`,
  `add_event`'s `unique`) matches only events its asker sees whole, and
  answers in the same words as for a title that is not there. A rule's
  command reads with the eyes of the person who saved it; a rule nobody
  saved sees home calendars at what they give everyone and personal ones
  not at all.
- **One level function** decides what reaches anyone, on every path: this
  API and its older routes, the topics `calendar` and `values:…`, the
  assistants' tools (`describe_device`, `list_devices`, `send_command`,
  `read_calendar`), CalDAV and feeds, rules and chats.
- **Surfaces.** A wall panel gets what the person it is signed in as sees
  (the panels page suggests a person of its own for each panel, in no
  group, who sees personal calendars at `others`). A speaker gets nothing
  of a personal calendar unless its owner turned `speakers` on, a home
  calendar at most at the level the household as a whole sees it
  (`levels.others`), and a private event at `busy`, whoever asks: the
  room hears it. `GET /calendar/items?speaker=true` gives the items so,
  for the Kids view's "Read to me" on a speaker; a group
  chat nothing of a personal calendar; an AI assistant or model one only when its owner
  turned `ai` on.
- **Logs and values.** The activity log, the calendar's values, history
  and its events' data on the topics carry an item's text only when it is
  `full` for the whole household and not private. Otherwise an event's
  data keeps only `event`, `occurrence`, `starts`, `ends`, `all_day`,
  `busy`, `private` and `kind`, with "(private event)" as its text, and a
  calendar command's activity entry keeps only times and ids in its
  `args`. The activity entry of an `added`, `changed` or `removed` names
  that change's own cause (the person, or the rule and its run); the
  calendar's other events name the calendar's device. A rule's trace keeps a reference to the item, never its text,
  and fills the text in at the reader's level when someone reads it.
- **Backups and the package.** HomeSM's own calendars, private events
  included, are in `home.db` and its backups, which only administrators
  download; provider tokens, app-specific passwords and synced events are
  not. The home's package carries a personal calendar kept in HomeSM, and
  its events, only with its owner's `package`, with its owner, levels,
  grants and every event's `private`, and never a secret, a feed or an app
  password ([The package](#the-package)).
- **When a person leaves the home** their provider tokens are revoked
  where the provider allows and deleted, their synced events removed, their
  app passwords revoked, every feed of their calendars and every feed they
  made stopped, their personal calendars kept in HomeSM hidden at once and
  deleted after 30 days unless an administrator keeps them as home
  calendars (`PATCH /calendars/{id}` with `owner: home`, only for a
  calendar whose owner left: it keeps the level its owner gave others,
  `busy` unless they shared more, as its `levels.others`, and every
  event's `private`), and the calendar steps of their rules stop, with the
  reason. Until it is kept or deleted, such a calendar exists for the
  administrators alone, at `busy`, so that they find it to keep it.

### Time items

A time item (`TimeItem`) is one occurrence of an event or one holiday:
its `kind` (`event`, `holiday`), its `calendar`, `event` and `occurrence`
(the event's id, `~` and the occurrence's original start), its time
(`starts`, `ends`, `all_day`, `zone`, and `end_zone` for an end written
in another zone), what it is (`title`, `place` with its `place_zone` and
`place_point`, `people`, `tags`), `status` and `busy`, the asker's `detail`, its
`colour` (the calendar's unless the event sets one), the rule that wrote
it (`origin`), whether it is a `meeting` and `repeats`, whether the
account's own attendee `declined` a meeting of a synced calendar (false
when left out; the Calendar tab shows such items only with the person's
`show_declined`), the other calendars that hold it (`also_in`) and what
the asker `can` do with it. Fields beyond the asker's level are left out.

- **A range** (`GET /calendar/items?from=&to=&calendars=&people=&layers=`):
  at most 92 days and 2,000 items, `more: true` when it cut, over every
  calendar the asker may see. The same event in two calendars (one
  iCalendar UID, or a copy of a HomeSM event) comes once.
- **Whom an item is for** (`people=`): an item matches a person when it is
  in a personal calendar they own or in a calendar for them (its
  `people`), or, only where the asker sees the item at `full`, when the
  item's own `people` name them. So asking person by person never tells
  whom an event seen at `titles` or `busy` is for.
- **An event at a level.** `GET /calendars/{id}/events/{event}` and a
  calendar's `items` give an event as its time item is given: at `titles`
  without notes, people, tags, reminders, origin, `created_by` or `other`,
  and its overrides without notes; at `busy` also with an empty title and
  without place, `place_zone`, `place_point` or `end_zone`, its overrides
  with their times alone.
  `other` goes only to those who may change the event.
- **Icons, stars and lists.** An event may have an `icon` (an emoji or a
  sign of at most 16 characters, drawn before its title and in the Kids
  view), a `star` (the Kids view counts the sleeps until it) and up to 3
  linked `lists` of the home. They are HomeSM's own: on an event kept in
  HomeSM in its row, on a synced event in the core's own table beside its
  people and colour; never written to an account, a feed, CalDAV or an
  export. They follow the title and place: shown at `titles` and above,
  never at `busy`, on every path the level function serves (the API,
  values, history, the activity log, MCP, rules). A link shows only to a
  person who may also see that list; anyone else gets nothing of it. Who
  may change the event sets them (on a synced meeting too, which HomeSM
  never changes in its account); a change of `lists` names the lists the
  asker sees, and links to lists the asker may not see stay. The 3 count
  every link: a fourth is `invalid` ("This event already has 3 lists"),
  naming none. A list that is removed leaves every event that linked it,
  kept in HomeSM or synced, at once.
- **A list fewer people see.** The event's own answer (`GET
  /calendars/{id}/events/{event}`, and a change's) names in `list_readers`
  each linked list that fewer people see than the event: of the people of
  the home who see the event at `titles` or above, those who may also see
  the list, the asker left out ("Only you", "Amy and you"). Their names go
  to whoever learns the names of a calendar's people, by the one rule of
  `GET /people` and the pictures (someone who lives in the home, an
  administrator, the home's wall panels); a visitor gets how many
  (`others`).
- **A list's events** (`GET /calendar/linked/{list}`): the events that
  link a list the asker may see, each as its next occurrence that has not
  ended (within 400 days), at the asker's level; those seen below
  `titles` are left out. At most 10, the soonest first.
- **A wish** (`POST /calendar/wish`): from the Kids view, a child asks for
  something without changing any event. Each person who may change the
  calendar named (at `full`), the asker left out, gets a notification in
  their language with "Make it an event", which opens a new event's sheet
  in that calendar filled in from the wish; one answer closes it for all.
  At most 10 wishes an hour a person. On a wall panel the card asks which
  child of the home wishes (`who`, one picture for each person marked
  `child` whom the panel's person sees),
  and only a panel's own person may name someone: the message then says
  the child's name and the event is for them; without one it is "A wish
  from Kitchen panel", for nobody. The answer says how many got it, and
  who only on a home calendar or one whose levels the asker sets (on
  someone else's personal calendar, who holds its owner's grants stays the
  owner's to know), only to an asker who learns a calendar's people (one
  who lives here, an administrator, a wall panel), and of them only the people the asker
  may see (`GET /people`): `to` names those, `others` counts the rest,
  so that the Kids view never says a name the reader does not know.
  `GET /calendar/wish?calendar=` (with `who` on a panel) answers the same
  before anything is sent, sending nothing and counting against no limit,
  so that the Send button says "Send to Mum and Dad" with their pictures.
- **A child's four wishes** (`GET`, `PUT`, `DELETE /people/{id}/wishes`):
  the Kids view offers each child four wishes, each an emoji and a short
  text, and a wall panel's "Who wishes?" offers the chosen child's four. An
  administrator or one of the child's parents chooses them: the adults who
  live in the home and may change a home calendar kept in HomeSM
  (`control` on it, and see it whole), children left out; the inner circle
  (grandparents, a babysitter) and guests do not, even with `control`. Until
  someone chooses, `wishes` is left out and the Kids view offers the usual
  four in the reader's language: 🦁 Zoo, 🍕 Pizza night, 🎬 Film, 🏊
  Swimming; `DELETE` brings them back. Only a child of the home has wishes
  chosen (`invalid` for anyone else); whoever may see the person, and the
  child's parents, read them. They are kept in `home.db` (`person_wish`)
  and read when asked for, never held in memory; the Kids view reads them
  as it opens and the panel when a child is picked.
- **The Kids view** is a view of the tab drawn from the same items at the
  same levels: a parent's event the child sees at `busy` is "Amy is busy"
  with her picture, and nothing more: the name of the first person it is
  for, else of the person its calendar is for, else of its owner, and
  "Someone is busy" when none of them is named to the reader (a visitor
  learns no calendar's people, `GET /people`). A person's view setting `kids` opens
  the tab there: left out, the core answers it on for a person in a group
  made from the `young_ones` preset. A child of the home (in such a group)
  changes no events of a calendar that is not their own: the core refuses
  such a write on every path (`forbidden`): this API, CalDAV, the
  capability's commands (`POST /devices/{id}/command`, MCP's
  `send_command` and `add_event`) and the rules a child would save; their
  items there have an empty `can`, the calendar is not `writable` for
  them, and the view has no edit buttons; they tick their chores, and send
  wishes. A calendar a child owns (one a teenager made or linked) is theirs
  to write, as anyone's own is.
- **Days** (`GET /calendar/days?from=&to=`): at most 400 days; per day
  the items of each calendar, the holidays' names and the day's type
  (`vacation`, `day_off`, `public_holiday`, `half_day`,
  `school_holiday`, `weekend`, `workday`), for a year and a month's dots.
  At most 20,000 occurrences a request; a day past them is `many`. A
  person's day type is worked out only from the calendars the asker sees
  at `busy` or above, and a calendar marked `days_off` or `vacation`
  counts only where the asker sees it at `titles` or above
  ([rules](rules.md#day-types)).
- **Holiday layers** are the home's holiday areas and the asker's own, as
  `PUT /holidays/settings/home` (administrators) and `PUT
  /holidays/settings/me` set them: at most 10 areas, each followed by its
  school layer where it has one, so at most 20 layers. The school
  holidays are the asker's setting's: someone with an area of their own
  sees that area's school holidays, not the home's.
- **The calendars** (`GET /calendars`): each with `source`, `owner`,
  `colour`, the asker's `level`, `writable`, `synced_at` and `state`
  (`too_large` when a limit cut it, with `left_out`).
- **The person's view** (`GET`, `PUT /calendar/view`): their sets of
  calendars ("Family", "Kids", "Me"), the last view and set, and
  their calendar settings, on the hub, the same on every device: at most
  16 KiB. A change of its last view alone, within a minute of the last
  write, is held in memory (at most 1,000 people's views) and written with
  the next write. A set shows its calendars and the calendars and events
  of its people; one that names neither shows every calendar the person
  sees, those added later too, as the default "Family" (`family`) does;
  the default "Me" (`me`) names the person. `without` hides people in a
  set: an item goes when everyone it is for is hidden, so one for Leo alone
  goes with Leo, wherever it stands, and one for Leo and Mia stays while Mia
  shows. An item is for the people it names; one that names nobody is for
  the person its calendar is for alone, and in a calendar of the home or of
  several people for nobody, so it stays. `nothing: true` is a set with
  everything switched off, in one that names neither a calendar nor a
  person. The hub keeps both and the page leaves the items out, on every
  device and a wall panel alike. A set names only calendars and
  holiday layers the person sees: one they no longer see (removed, hidden
  from them since, a region's school layer whose school holidays went) is
  left out of what `GET` answers and of what `PUT` keeps, never refused,
  so the rest of the view is saved. So is a person who left the home. A set
  that named only what is gone has `nothing` then, so that it does not turn
  into every calendar. A layer replaced by another (an area
  changed) is named by the one that took its place.
- **Live:** the topic `calendar` sends `{calendars, from, to}` when
  something in that range changed, for the page to read it again,
  `{calendars, list: true}` when the calendars themselves changed, and
  `{calendars, reminder: {calendar, occurrence, at}}` when an event's
  reminder falls due (no text: a page shows the item it holds, at its
  reader's level; a family board shows it when its panel's `reminders`
  is on).
- **One calendar** (`/calendars/{id}`, `/calendars/{id}/occurrences`,
  `/calendars/{id}/calendar.ics`) answers at the asker's level too, and as
  one that does not exist below `busy`; an occurrence carries its `event`
  and `occurrence`, and `more` when 500 cut it.

### Calendars kept in HomeSM

A home keeps up to 20 calendars of its own, with up to 1,000 events each.

- **An event** has a title (1 to 100 characters), a start and an end
  (instants; or days, the last day included, for an event of whole days)
  in its own time zone (`zone`, the home's unless set), how it repeats (an
  iCalendar `RRULE`: daily, weekly, monthly or yearly, with an interval, a
  count or an end, weekdays, days of the month and months; and
  HomeSM's `repeat_skip`: `workdays_only`, `skip_public_holidays` or
  `skip_school_holidays`, worked out against the home's holiday areas;
  `skip_school_holidays` leaves out the school holidays of the
  home's areas, where its setting takes them in, and its public holidays,
  when schools are closed too),
  the occurrences it leaves out (up to 100) and those changed on their own
  (`overrides`, up to 100, kept with the series by their original start),
  notes (up to 500 characters), the people it is for (up to 10, as Lists'
  items), a place (200 characters, with its point on the map to 5
  decimals and the home's zone it lies in), an end in another time zone
  than its start (`end_zone`, a flight's arrival), up to 10
  tags of 32 characters, a colour, a status (`confirmed`, `tentative`,
  `cancelled`), whether it is busy, whether it is private, up to 3
  reminders (minutes before it starts), and when it was made and changed,
  by whom, its sequence and the rule that wrote it. An event of whole
  days lasts from midnight to midnight in its zone; a repeating event
  keeps its local time when summer time begins or ends there.
- **Made and changed** in the UI, by rules and assistants, through the
  API (`POST /calendars/{id}/events`, `GET`, `PATCH` and `DELETE` on
  `/calendars/{id}/events/{event}`) and from phones over CalDAV. A change
  or a removal names one occurrence with `occurrence=` and what it reaches
  with `scope=this|following|all`; `following` from a series' first
  occurrence is the whole series, and a series moved whole takes the
  occurrences it leaves out and those changed on their own along, by as
  many days and as much local time of day. The values and events follow
  at once.
- **Undo of a removal.** Removing an event, an occurrence or a series from
  one occurrence on answers an `undo`, which `POST /calendars/{id}/undo`
  takes for 30 s, from those who may change the calendar: the event comes
  back as it was, with its id and UID, notes, people, copies and origin,
  its copies are written again in their calendars (the removal took them
  along), and its tombstone goes, so phones read it again. It is a change
  of the store like any (`added` for a whole event back, else `changed`),
  with the asker as its cause. An undo that is unknown, older than 30 s or
  of another calendar is `not_found`; one whose event changed since, or
  was added again, is `changed_since`. The core keeps at most 16 at once,
  the oldest dropped first.
- **Brought in** from an iCalendar file another program wrote (`POST
  /calendars/{id}/import`, added to the calendar's events or, with
  `replace`, in their place: `replace` only for a personal calendar's
  owner, or with the right to control a home calendar, and it removes only
  the events the asker sees whole, leaving the others, such as another
  person's private event, in place and counted in the answer's `kept`;
  the request is at most 1 MiB, the file in it): each `VEVENT` with
  its title, times and their zone, its rule when the reader expands it
  (else its first occurrence alone), the dates it leaves out, its
  description as notes, its `LOCATION` with its `GEO`, an end's own
  `TZID` (`end_zone`), `CATEGORIES` as tags, `CLASS`,
  `TRANSP`, `SEQUENCE`, `LAST-MODIFIED`, its relative display and audio
  `VALARM`s as reminders, and its `ATTENDEE`s and `ORGANIZER`, which make
  it a meeting; an occurrence changed on its own stays with its series as
  an override, and an added date (`RDATE`) becomes an event of its own.
  `X-HOMESM-ORIGIN` and `X-HOMESM-EVENT` are dropped: an origin is
  HomeSM's own record, never read from a file. Of an event's attendees and
  organiser it keeps at most 11 lines of 1 KiB each, as they were read.
  The answer counts what was added and what was left out. An import fires
  no `added`: it is not a change of one event.
- **Written out** as iCalendar (`GET /calendars/{id}/calendar.ics`, feeds
  and CalDAV): the home's time zone as a `VTIMEZONE`, each event with its
  overrides as `RECURRENCE-ID` instances, and a holiday-aware repeat with
  an `EXDATE` per day it skips, so phones show the same dates (the days
  from the start of last year to the end of next year in the home's zone,
  at most 500 an event). What is served of such an event changes only with
  the event, the home's holiday setting, the holiday data of a new version,
  or the year: each of those moves the event's change on, so a phone that
  syncs by the change counter reads it again. An event in a zone of its own is written in that
  zone, with its `VTIMEZONE`, and an end in another zone with that zone's
  `TZID` and `VTIMEZONE`. What an
  event carries is an allow-list, by the level it is served at: at
  `titles` `UID`, `DTSTAMP`, `DTSTART`, `DTEND` or `DURATION`, `RRULE`,
  `RDATE`, `EXDATE`, `RECURRENCE-ID`, `SUMMARY`, `LOCATION` with its
  `GEO`, `STATUS`, `TRANSP` and `SEQUENCE`; at `busy` the same without
  `LOCATION` and `GEO`, and an end in the start's zone, with
  `SUMMARY` "Busy" and `CLASS:PRIVATE`; everything else HomeSM keeps of it
  (notes, categories, alarms, attendees and the organiser) only at `full`.
  Attachments and other properties of a file brought in are not kept. `X-HOMESM-ORIGIN` and `X-HOMESM-EVENT` are
  never written out, and a feed never carries `ATTENDEE` or `ORGANIZER`
  at any level.
- **Kept** in `home.db` (`calendar_event`, `calendar`), in a home's
  package with the calendar's device (a personal one with its owner's
  `package`), and in its restore from a backup, which brings back every
  column of a calendar and its events, for a calendar of any module's
  device, and moves the calendar's change counter on so that phones read
  the restored events. Each calendar has a change counter, and a removed
  event leaves a tombstone, written in the same transaction, kept 30
  days, at most 2,000 a calendar; CalDAV's `sync-collection` answers from
  them.
- **Reminders** (for those who take them from HomeSM, `reminders_from`) go
  to the people an event is for, else to the calendar's owner, or for a
  home calendar to whoever may change it, but only to those who see the
  item at `titles` or above: a private event reminds only its owners. The
  text is at each recipient's level, and a reminder on a wall panel at
  the level of the panel's person: a family board whose `reminders` is on
  shows each as it falls due, from the topic `calendar`, over the item it
  holds (none for an item it shows below `titles`), for 10 minutes or
  until touched. An event's reminder is minutes before its start: before
  a timed event that stretch of time; before an event of whole days, which
  starts at its first day's midnight, a time of a day before it on the
  home's clock (1,740 minutes is 2 days before at 19:00, and stays at
  19:00 across a summer-time change). A new event takes the person's
  default reminder, `settings.reminder` for a timed one and
  `settings.all_day_reminder` for one of whole days. Reminders are dealt
  with in order of their instants, each once, at most 50 at one instant:
  a reminder whose instant passes while others are being sent goes next.
  An event with linked lists says what is left on each list the
  recipient may see ("Go to the store at 17:00 · 5 things on
  Shopping"), with a button for each that opens it.
- **A chat's `/today`** (beside the lists' `/buy` and `/list`,
  [messages](../modules/messages.md#commands-of-ones-own)) answers the
  events of the home's calendars from now to the end of the day, those of
  whole days first, "Today: 08:00 school run, 15:30 dentist", 20 at most,
  in the person's language: at the level of the person whose channel the
  chat is, so an event they see at `busy` reads "busy"; as a group chat sees
  them for a chat of several (home calendars at the level they give
  everyone, nothing of a personal calendar); none for a chat that is
  nobody's channel.
- **The index.** The core keeps the occurrences of every calendar, kept or
  synced, from one day back to 37 days ahead, and nothing else of their
  events in memory: at most 500 a calendar and 5,000 in all. A calendar
  past its cap is `too_large`, with what it left out, and the rule editor
  says so. Longer ranges are read from `home.db` and worked out when asked.
  Its next change (an occurrence starts, ends, comes `soon` or reminds, a
  day begins) is one exact timer for all of a home's calendars; a calendar
  that changes is worked out again alone. An event more than five minutes
  late (the machine was asleep) is not sent.

### Places and time zones in events

- **The Where field** suggests, in this order, the home's own place and
  its zones (`GET /calendar/places`, for those who may see the zones),
  the places this home used before, and addresses from the map's address
  search (`GET /maps/search`, only where the home has address search on;
  the typed words then go to Photon through the core, as for the home's
  own address).
- **Places used before** are the last 50 places events of the home were
  given, kept in `home.db` (`calendar_place`) with their point, their
  zone, the calendar they were last used in and when. Only events of
  calendars kept in HomeSM add to them, never a private event or a synced
  calendar's, and a place is listed only to a person who sees the
  calendar it was last used in at `titles` or above. A place stays only
  while an event of that calendar that is not private has it: when the
  last such event is removed or made private, the place goes. Removing a
  calendar removes its places.
- **A chosen place** keeps its text, its point (`place_point`, to 5
  decimals) and, when the point lies in one of the home's circles, that
  zone (`place_zone`: the home's own place by its `p_…` id, else a `z_…`
  zone), which the core works out when only the point is given (a zone of
  `null` with a point too) or when the zone given is no longer one of the
  home's (removed in Settings › Zones: such a zone is never refused, and
  the places used before no longer name it). Text
  typed without a suggestion is kept without a point.
- **Synced events.** Their `LOCATION` is matched against the home's zones
  (the text is a zone's name) and the places used before that the asker
  may see (the place's name, the text before its first comma, of at least
  4 letters, is the `LOCATION` or stands in it as whole words, the longest
  such name first; letters compared without case, accents or dots), when
  the event is read whole (`GET /calendars/{id}/events/{event}`, with
  `place_matched`); it is never
  sent to the address search by itself. A person who may change the event
  presses "Find on the map" (offered also for a matched place), which asks `GET /maps/search` with its text,
  and the point they keep is the core's own, beside the event's people and
  colour (`calendar_synced`), never written into the account.
- **Levels.** `place_point` and `place_zone` go with `place`: at `titles`
  and above, never at `busy`, on every path (the API, values, history, the
  activity log, MCP, rules, CalDAV and feeds, through the calendar's level
  function). They go out as iCalendar's `GEO` wherever `LOCATION` goes
  out.
- **Time zones.** An event's times are kept in its own zone (`zone`), and
  its end in `end_zone` when that differs (a flight from London at 10:00 to
  New York at 13:00): `DTEND` keeps its own `TZID` in exports, feeds,
  CalDAV and imports. A synced event has no `end_zone` (`invalid`). Views are
  drawn in the home's zone, or the device's while a person who chose
  `times_where_i_am` is away.

### The weather at an event

`GET /calendar/forecast?calendar=&event=` (with `occurrence` for one
occurrence of a repeating event) answers the weather at the event's place
over its time, summed up (`EventForecast`), for its sheet, the agenda card
and the Kids view:

- **The level gate first.** The weather tells where an event is, so it
  goes only to those who see its place: the event at `titles` or above,
  through the calendar's level function. A private event of someone else, a
  calendar seen at `busy` and a hidden one answer `404 not_found`, and no
  module is asked.
- **The point:** the event's `place_point`, else the centre of its
  `place_zone`, else the home's own place (Settings › Where); a place in
  the home's own circle is the home's. It is rounded to 2 decimals, about a
  kilometre, and that is all of the event that leaves the core: never a
  title, a place's text or a person. `place` says which was used: `event`,
  `zone` or `home`.
- **The time:** the event's span from the current hour on, within the
  forecast and at most 3 days; for a timed event shorter than an hour, the
  hour that holds its start. The answer covers the forecast's steps that
  overlap it (`starts`, `ends`): the worst weather in it (`condition`, in
  this order: thunder, snow, sleet, rain, fog, cloudy, partly cloudy,
  clear), the lowest and highest temperature, the precipitation in all and
  the strongest wind. `daylight` is false when the sun is down all the
  while: the app then shows a clear sky with a moon.
- **Where it comes from:** a module that offers `forecast`
  ([module protocol](module-protocol.md#the-weather-at-a-place)), asked
  with `weather.forecast` for the next 10 days at the point: the online
  module, from MET Norway, while the home has a forecast from it. Its
  answer is kept in memory for 30 minutes per point, at most 64 points,
  and never on disk.
- **No forecast:** `404 no_forecast` for an event that has ended, starts
  after the forecast's end (about 9 days), is not found from a day before
  now to 10 days ahead, or has no place in a home without one; `503
  forecast_unavailable` while no module gives the weather at a place, or
  the module failed. A page shows nothing then.

### Synced calendars

The module `calsync` links calendars of accounts and links: the core starts
it when a person opens "Link a calendar" and keeps it running while any
external calendar is linked, and stops it 10 minutes after the last one is
removed and a set-up conversation of it was last touched. A home without one runs no such
process. Opening "Link a calendar" waits for the module's start, as long
as it takes on a busy machine (at most a minute), and answers with the
conversation's first step; only a start that failed answers `503
module_unavailable`. At most 20 external calendars a home (the core counts them and
tells the conversation how many more it may add; past 20, starting it
answers 409 `limit`), 200 in the installation (`calsync` is one process
for a building's homes), and 5,000 stored objects each, synced from 35
days back to 13 months ahead. `calsync` sends no
values and no `started`, `ended`, `soon` or `reminder` for them: the core
makes those from its index, as for every calendar. It sends `added`,
`changed` and `removed` when its store takes a change, with their cause,
and `write_failed` when it gives a change up; the core applies the levels
to all of it before it reaches anyone
([module protocol](module-protocol.md#calendars)).

| Account | Signing in | Writing |
|---|---|---|
| Google | at Google, pasting back the address the website's `/signed-in/` page shows (the authorization code with PKCE); linking asks to read only, the first save asks once more to write | events, never a meeting |
| Microsoft (personal) | a code entered at Microsoft (the device flow); linking asks to read, the first save asks once more to write | events whose repeat Graph can say, never a meeting |
| iCloud | CalDAV with an app-specific password, which the steps help make | events, never Reminders |
| Any CalDAV | its address, a user name and a password | events, never a meeting |
| A link | the secret address | none |

- **Linking.** "Link a calendar" is `calsync`'s set-up conversation
  `link_calendar` (`POST /modules/calsync/setup`), which needs the right
  to control the home, and is never open to a person whose rights hold
  only at some hours (a guest) or to a request from away, through Remote
  Link or [the tunnel door](#hours-and-the-home-network) (the WireGuard
  VPN, Tailscale) (403): the hub reads an address the asker gives. The calendars it adds are the
  asker's own, or the home's for a
  person who may configure the home (`owner: home`; 403 for anyone else).
  The core keeps each new calendar's owner as `calsync` announces it,
  before anyone reads it, and it is seen by its linker alone until its
  first `calendar.state` says whether the account owns it. Then a personal
  one shows others the home's `personal_level` (busy, unless set) and a
  home one is seen whole; one the account does not own, one shared with
  it (`account.own` false), stays seen by its linker alone (`levels.others`
  `hidden`). The core starts `calsync` for the conversation when it is
  stopped.
- **The app.** Google and Microsoft sign in through HomeSM's own app,
  built in, or the household's own (`calsync`'s conversation `own_app`,
  under More options in the set-up, for a person who may configure the
  home, kept in `calsync`'s `private/`); each account keeps the app it
  came from. With neither, Google and Microsoft are not offered.
- **The account's state.** `calsync` tells the core how each calendar
  stands (`calendar.state`): `GET /calendars` gives `synced_at`, `state`,
  `left_out`, `account` (`provider`, `write`, `app`, `own`) and
  `writable` from it. A refused sign-in makes the calendar `sign_in_again`
  and tells its owner, whose "Sign in again" is the device's reconnect
  (`POST /devices/{id}/reconnect`, `calsync`'s `sign_in_again`); the
  calendar keeps its last copy, `stale`, and no rule fires twice when it
  comes back.
- **After a restore.** `calsync`'s accounts stay with the machine
  (module-protocol.md, "What a module must also do"), so a restore
  can bring back a home that does not hold the same
  calendars as the module. Such a calendar is `link_again`. One the module
  no longer has stays empty, with its settings, until its owner links the
  account again or it is removed. One the module has and this home has no
  settings of (linked after the backup was made, and announced by no
  set-up conversation) is nobody's: its account was given for settings
  this home does not have. It is seen by the administrators alone, at
  `busy`, so that they find it and remove it (`PATCH` with `owner: home`
  is `invalid` for it), and it goes with its account after 30 days. Its
  owner links the account again.
- **Where a change is saved.** HomeSM reads every calendar it links and
  writes into an account only once that account's owner gave the
  permission to write (`account.write` `granted`, or `password` for a
  CalDAV calendar set to `edit`). A change to a synced event is saved
  where it lives, after the sheet says so ("This event is stored in Amy's
  Google calendar. Save the change there too?", unless the person ticked
  "Don't ask again for this calendar"): HomeSM keeps no version of its own.
  A save by someone else needs the owner's `edit` grant (`forbidden`
  otherwise). While the account has not given the permission, a save is
  refused with `account_write_needed` (409) and nothing is kept; the
  answer's `field` names the calendar it is about when it is not the one
  asked (`/also_in/1`). For the calendar's owner the page starts `POST /calendars/{id}/allow-write`
  (`calsync`'s `allow_writing`, the provider's second consent) and saves
  again once it ends `done`; anyone else's sheet says that the owner has
  to allow saving first. A rule writes only into accounts that gave the
  permission already, and cannot ask for it.
- **What a synced event takes.** Its title, times, zone, repeat and the
  dates it leaves out (as far as its provider can say them), notes, place,
  tags, status, busy, private (as the provider's private mark) and
  reminders are written into its account, sent to `calsync` as the
  arguments of the capability's `add_event` and `change_event`; its
  `people` and `colour` are kept by the core itself (`home.db`), set by
  those who may change the event, and an attendee who is one of
  `calsync`'s own accounts makes the owner of that account's calendars one
  of its `people` until someone sets them. Its `people`, `colour`,
  `place_point`, `icon`, `star` and `lists` given with a new event are
  checked at once and kept with its write: once `calsync` names the new
  event (the result `event` of `add_event`, with the outcome `stored`)
  the core keeps them as for any synced event (at most 100 new events'
  wait, each at most an hour). `repeat_skip` and
  `also_in`, which only events kept in HomeSM have, are refused on a
  synced event (`invalid`, with the field).
- **Occurrences and scopes.** A change or a removal names an occurrence of
  a synced event as of an event kept in HomeSM: the event's own id, or
  `<event>~<original start>` in iCalendar's UTC form or as a date; any
  other form, another event's included, is `invalid` (`field`
  `occurrence`) before `calsync` sees it. `scope=following` ends the series
  in its account the day before and makes the rest a series of its own,
  in Google, Outlook and CalDAV alike, with the occurrences changed on
  their own and the dates left out from there on; from the series' first
  occurrence it is the series itself. An occurrence moved with
  `scope=all` moves the whole series by as much, from the series' own
  start as the account holds it.
- **A change to a synced calendar is an operation** (`202`) that ends
  `stored` once `calsync` holds it durably: the account takes it when it
  can, retried from 1 minute to 1 hour, and the event shows the change at
  once. A change the account has not taken after 24 hours is given up:
  the event goes back to the account's version, HomeSM's is kept as the
  other version, and the calendar's owner gets a notice (from the
  calendar's event `write_failed`). At most 500 changes wait a calendar
  and 2,000 a home; past them a change is `limit_reached`.
- **Meetings** of a synced calendar (attendees other than the account
  itself, or another's organiser) are shown and never changed or removed
  (`meeting`, 409), since a write could send mail to their attendees;
  their sheet says "Change it in Google". A meeting in a calendar kept in
  HomeSM, brought in from a file, is changed like any event: HomeSM sends
  no invitations. No write ever adds attendees, so no invitation leaves.
- **Both sides changed.** A change from both sides merges field by field;
  on a field changed on both, the account's version wins and HomeSM's is
  kept 30 days as the event's `other`, which `POST
  /calendars/{id}/events/{event}/restore` brings back.
- **Also in.** A HomeSM event may have copies in up to 5 synced calendars
  (`also_in`), each written there and kept in step both ways: a change to
  a copy is a change of the original, which goes on to the other copies,
  and fires no `added`; a copy fires no events of its own. The copy of an
  event in a `trusted` calendar is written one way, from HomeSM to the
  account: a change made in it is not taken back, the original is written
  over it again, and the event's sheet says so. A copy of a private event
  is written with its provider's private mark (Google's `visibility`
  `private`, Graph's `sensitivity` `private`, `CLASS:PRIVATE`): the core
  sends the original's `private` with the copy's `add_event`, and with a
  `change_event` to each copy when it changes. Removing the original removes the copies;
  removing a copy, after asking, stops that copy alone. A copy carries the
  original's id (Google's private extended property `homesm_event`, a
  single-value extended property on Graph, `X-HOMESM-EVENT` on CalDAV),
  which `calsync` writes but never trusts when it reads it back: it knows
  its copies from its own store. It shows once. A copy is compared with its
  original by its title, place, status, busy and, for a single event, its
  times: a copy that differs was changed in the account, unless it still
  shows what the core sent before the original's last change; a set the
  module sends whole (after it starts, after a full read) is never taken
  for a change, and a copy that differs then gets the original again. A
  change of a series' times made in a copy is not taken back. Only the core asks for a
  copy (`copy_of`): an add from a person, a rule, a routine or an
  assistant that names `copy_of` is `forbidden`.
- **Polling.** Every 15 minutes unless the calendar's owner chose
  otherwise (`every`, 5 to 60); every 2 minutes for the synced calendars
  on screen while a person touches the Calendar tab (`POST
  /calendar/watch`, sent by the page at most once a minute while it is
  touched), until 5 minutes after the last touch. "Sync now" (`POST
  /calendars/{id}/sync`) reads the account at once, at most once a minute.
  The tab says when each was last read (`synced_at`).

### Calendars on other devices

The core serves HomeSM's own calendars over CalDAV on its own listener, so
iPhones, Macs, Thunderbird and Android with DAVx5 show and change them in
their own apps, offline, with no other cloud in between.

- **Addresses.** `/.well-known/caldav` leads to `/dav/`, with a principal
  and a calendar home per person: their own calendars, the home calendars
  they may see, other people's calendars at the level their owners give
  them, and the holiday layers, read-only: each public holiday a day of its
  own, and where the setting takes school holidays in each period one all-day
  event over its days, on the school layer, as the tab shows them. A layer is named as `GET /calendars` names it (a school
  type after its region: "Mecklenburg-Western Pomerania · Vocational
  Schools"; a region's own school layer "School holidays · Bavaria"). Each calendar's path carries its
  home's id, so a person of several homes sees all of them. Synced
  calendars are not served again.
- **Signing in:** Basic, with the app password's login name (matched
  without regard to capitals: a phone may give it a capital first letter)
  and its secret, whose dashes and spaces do not count; anything else is
  `401` with `WWW-Authenticate`. After five failures of a login name or a
  network within 15 minutes a sign-in waits as a person's does (`429` with
  `Retry-After`).
- **Requests:** `PROPFIND`, `REPORT` (`calendar-query`,
  `calendar-multiget`, `sync-collection`), `GET`, `PUT` (`If-Match`,
  `If-None-Match: *`) and `DELETE`, with `getctag` and strong `ETag`s made
  from what this person is served, so a change of level reaches the
  phone. A resource served to the person below `full`, by the calendar's
  level or by an event's `private` cap, is read-only: its
  `current-user-privilege-set` lacks `write-content`, `PUT` and `DELETE`
  on it are `403` with `DAV:need-privileges`, and nothing the server
  stores is ever made from a redacted copy. A `PUT` whose `UID` belongs to
  another event or address is refused with `CALDAV:no-uid-conflict`, and
  a `PUT`'s `X-HOMESM-ORIGIN` and `X-HOMESM-EVENT` are dropped. A `PUT`
  writes the event whole as the phone sent it and keeps what only HomeSM
  has of it (its people, colour, place's zone, holiday-aware repeat, copies,
  creator and origin); reminders come from it only for a person who takes
  them from the phone, and the dates a holiday-aware repeat leaves out stay
  HomeSM's. An object is named by its event's UID and `.ics`; a phone that
  names a new event otherwise keeps its name. `expand`
  and `limit-recurrence-set` cover at most 92 days and 2,000 occurrences,
  else `403` (`CALDAV:supported-filter`). A `sync-collection` token older
  than the tombstones is answered `DAV:valid-sync-token`, and the phone
  reads the calendar whole.
- **App passwords** (`/people/{id}/calendar-passwords`): one per person and
  device, made only by the person, for themselves (a person with a
  sign-in); an administrator may list and revoke them, not make them. A
  random secret of at least 128 bits shown once, with its own login name,
  which the core makes from the person's and the device's names
  (`amy-ipad`) and keeps unique in the installation by adding a number to
  one that is taken (`amy-ipad-2`); its
  SHA-256 is kept in `secrets.db`, checked without Argon2id, never in the
  home's package. It reaches only `/dav/`, within the person's own hours
  and their groups' weekly hours and home network rule, each home's for
  its calendars: a home whose narrowing refuses now is left out of what
  `PROPFIND` lists. Its failures are counted in a table of their own and
  never touch the person's own sign-in. An iPhone or a Mac takes a
  configuration profile (`profile.mobileconfig`, the server and the login
  name, for the person or an administrator; the device asks for the
  password); Android takes DAVx5's steps and a QR code with the address,
  and Thunderbird and other programs the address alone (`GET
  /calendar/dav`: the one the profile names, at the home's Remote Link
  name while it is linked, else at the address the request came by).
- **Reminders without duplicates.** Each person chooses where theirs come
  from (`reminders_from` in their view): HomeSM (the default: the calendars
  served to that person carry no `VALARM`), or the phone's calendar app
  (HomeSM sends that person none).
- **A feed** (`/calendars/{id}/feed`): a read-only iCalendar address of a
  calendar kept in HomeSM, `/calendars/{id}/feed/{secret}.ics`, for a
  program that subscribes. Only a personal calendar's owner, or an
  administrator for a home calendar, makes it and chooses its level;
  private events are `busy` at most. Its secret is kept as a SHA-256 in
  `secrets.db`, with who made it (`made_by`), and can be made again. A
  feed stops when its calendar is hidden or changes owner, and when its
  maker leaves the home or may no longer make it. The file carries
  `NAME`, `COLOR` and `REFRESH-INTERVAL`, with an `ETag` and `304`.

### A schedule from a calendar

A helper of the type `calendar_schedule` follows the events of up to 20
`calendars` that match its `tags` and `words`: on while one runs and off
while none does, or with `values` a number (`on`, or the number of the
event's first tag in `values.tags`, while one runs; `off` while none does),
in `unit`, as a helper of the type `number` holds one: "while an event
tagged `office` runs, 21 °C, else 18 °C". It reads the calendars at the
level of the person who saved it last (`saved_by`, set by the core alone;
when nobody did, or they left the home, as a rule nobody saved reads
them), and is worked out again at start and after each sync, so it holds
through a long event and after a long outage
([rules](rules.md#calendars-in-rules)).

### A wake-up alarm

A helper of the type `alarm` is one `person`'s wake-up alarm, with the
capability [`alarm`](capabilities.md#the-catalogue): it rings at the weekday's
time, skips that person's days off, and rings earlier for their early
first event.

| Setting | Left out | What it does |
|---|---|---|
| `person` | (required) | Whose it is, one of the home's people; it stays, as the type does. |
| `times` | none | `mon` to `sun`, each `HH:MM` or null (it does not ring that day). |
| `skip` | `vacation`, `day_off`, `public_holiday` | The day types it does not ring on; `school_holiday` and `half_day` may be added. |
| `early` | lead 45, earliest `05:30` | `{ "lead": minutes, "earliest": "HH:MM" }`; null: never earlier. |
| `ahead` | 30 | Minutes before the ring the value `ahead` is, for heating and the like. |
| `snooze` | 9 | Minutes. |
| `ring_for` | 30 | Minutes it rings unanswered before it stops by itself. |
| `notify` | true | Its person gets a notification with Snooze and Stop when it rings. |

The core writes every setting left out with its default, and `GET` gives
each. In `PATCH /devices/{id}/helper` an `early` of null turns ringing
earlier off; any other field given as null takes its default.

| Value | What it holds |
|---|---|
| `state` | `off`, `ringing` or `snoozed` |
| `next` | the next ring, an instant, or none |
| `ahead` | `next` less `ahead` minutes, or none |
| `why` | `time`, or `early_event` when an early event made `next` earlier |
| `snoozed_until` | when a snoozed alarm rings again, or none |
| `skip_next` | whether the next ring is dropped |

No value, and no notification, carries an event's title, anything else of
a person's calendar, or anyone's day type but the alarm's person's.

**The next ring** is looked for day by day from today, in the home's time
zone, at most 8 days ahead:

1. **The day's type** is the person's own, their holiday area included
   ([rules, "Day types"](rules.md#day-types)), the most specific that
   holds: a public holiday on a weekday is a public holiday, not a
   workday, and the home's holiday is the vacation of everyone who lives
   here. A day of a type in `skip` has no ring.
2. **The time** is its weekday's in `times`; a day with none has no ring.
3. **Earlier for an early event:** with `early`, the person's first event
   of the day that counts moves the ring to `lead` minutes before it when
   that is before the time, but never before `earliest`. An event counts as
   for a clash: an event, busy, not cancelled, not declined, timed and
   shorter than 24 hours, not in a calendar marked days off or vacation,
   and holding the person's time (they are among its people, or it names
   nobody and its calendar is theirs). The calendars are read through the
   level function as that person sees them.
4. **A ring already past** moves on to the next one. `skip_next` drops the
   next ring, and clears itself once that ring's time has passed.

It is worked out again when its settings change, when the day types or the
home's calendars change (a sync, an event added, a calendar marked days
off), at local midnight, when the clock moves to or from summer time, when
the home's time zone changes and when a ring ends. The helpers' one task
wakes for it exactly when it is due.

**Ringing.** At `next`, `state` becomes `ringing`; with `notify` its person
gets a notification of high importance, "Time to get up: 06:45" in their
language, with **Snooze** and **Stop**. Quiet hours never quieten it. It
reaches every device the person is signed in on, a wall panel signed in as
them included, and the channels they chose. Its answers go to the alarm
before anything else waits for them.

- **Snooze** (`snooze`, or the notification's Snooze): `snoozed` until now
  and `snooze` minutes, then `ringing` again with a new notification in
  place of the old one.
- **Stop** (`stop`, or the notification's Stop or dismissing it), or
  `ring_for` minutes unanswered, ends it: `off`, and the next ring worked
  out again. The notification is marked done wherever it shows.
- **`skip`** with `skip_next` true or false sets `skip_next`.
- **`ring`** rings now, to try it out, as a real ring does.
- **A ring that is `ring_for` late or more** does not ring: a ring whose
  time passed while the core was stopped or the machine slept, and a snooze
  that ended then. What it keeps of a ring (ringing since, snoozed until,
  its notification, a dropped ring) is written to `home.db` with the
  helper's settings, so a restart in the middle of a ring keeps it.

**Rights.** A person adds, changes, snoozes and stops their own alarm,
without the right to configure the home; those who may configure the home
do it for anyone's, children's included. Anyone else who sees the device
sees its values, and changes and commands nothing of it. A person has at
most 4 alarms.

### Limits

| Limit | Value |
|---|---|
| Calendars kept in HomeSM | 20 a home, 1,000 events each |
| External calendars | 20 a home and 200 in the installation, 5,000 stored objects each, 35 days back to 13 months ahead |
| An event | a title of 100 characters, notes of 500, a place of 200, a rule of 256, 100 dates left out, 100 overrides, 10 people, 10 tags of 32, 3 reminders, copies in 5 calendars, at most 366 days long |
| Lists an event links | 3, counting those the asker does not see (a fourth is `invalid`, naming none) |
| A list's events (`/calendar/linked/{list}`) | 10, within 400 days |
| Wishes (`/calendar/wish`) | 10 an hour a person; a wish of 60 characters; 100 open wishes remembered to close for all at one answer (past them the oldest is closed by its own answer only); the people of the last hour counted, 1,000 (past them `limit_reached`) |
| A child's wishes (`/people/{id}/wishes`) | exactly 4 a child, each an emoji of at most 16 characters and a text of 1 to 30 characters |
| What the children call a person (`kids_name`) | 30 characters |
| The index | 1 day back to 37 days ahead; 500 occurrences a calendar, 5,000 in all |
| Places used before | 50 a home (`GET /calendar/places`) |
| Tombstones | 30 days, 2,000 a calendar |
| `/calendar/items` | 92 days, 2,000 items, 60 calendars and 20 people named |
| `/calendar/days` | 400 days, 20,000 occurrences worked out |
| `/calendars/{id}/occurrences` | 92 days, 500 occurrences |
| `/calendar/forecast` | an event's time from this hour on, at most 3 days; answers kept 30 minutes for 64 points |
| A person's view | 20 sets of 60 calendars, 20 people and 20 hidden people; its last view written at most once a minute |
| Levels and grants | 100 people and 50 groups each |
| Holiday layers | 10 areas a person sees, the home's and their own; 20 layers with their school layers |
| Undo of a removal | 30 s; 16 kept at once, the oldest dropped first |
| Changes waiting for an account (`stored`) | 500 a calendar, 2,000 a home, each given up after 24 hours |
| CalDAV | 10 clients at once (requests served together; `503` with `Retry-After` past them), a `PUT` of 256 KiB, 200 addresses in a multiget, no `Depth: infinity`, `expand` over 92 days and 2,000 occurrences |
| App passwords | 10 a person; a login name of 2 to 48 characters, unique in the installation |
| Feeds | one a calendar |
| An import (`/calendars/{id}/import`) | its request 1 MiB, the API's limit for a body, the file within it |
| Event reminders | at most 50 sent at one instant; those past it at that instant are not sent |
| Holiday layers read at once | 2,000 days, for a rule's or a reminder's range: a year of a home's five areas is far below it |
| A chat's `/today` | the events from now to the end of the day, 20 at most |
| Wake-up alarms | 4 a person; a next ring looked for 8 days ahead; `early` 0 to 240 minutes before, `ahead` 0 to 240, `snooze` 1 to 60, `ring_for` 1 to 120 |

## Lists kept in HomeSM

A home keeps its own lists: the shopping, the things to do, the
household's chores. Each is a device of the module `lists`, which has no
process, of the kind `list`, with one part, `main`, with the capability
[`list`](capabilities.md#lists-and-this-machine): its values count the
items to do (`open`) and those due (`due`), and an item added, ticked off,
removed or falling due is an event with the item's text, so rules add
items, tick them off and hear about them. It is renamed, put in a room,
hidden and removed with its items as a device (a hidden one says so:
`List.hidden`), and its rights are a device's: those who see it read its
items and what it remembers, those who control it change its items, those
who configure it choose its kind; adding a list needs `configure` for the
home or the place it goes in. A private list is a list with rights.

- **Its kind** (`shopping`, `todo`, `chores`) is chosen when it is added
  and changed with `PATCH /lists/{id}`; it chooses the list's view in the
  UI. A list added without one is a shopping list when its name is like
  one ("Shopping", "Einkauf", "Courses", "Compras", in any case and within a
  longer name), else a to-do list; a list without a kind (from an older
  file or package) gets its kind so when the core starts. **The default list** of each kind
  (`List.default`) is the one chosen with `PATCH` (`default: true`), else
  the first added of that kind in the home: the list meant when none is
  named.
- **An item** has a text (1 to 200 characters, one line), a done mark, a
  due date or time (a date falls due when that day begins in the home's
  time zone), when it was added and by whom, when it was ticked off and by
  whom (`added_by`, `done_by`: a person, a wall panel HomeSM knows by the
  name it had then, or a rule, routine or scene, each with its name as it
  is now), and its `position`. A browser on a wall panel sends the panel
  (`by`) and the item is the panel's; one sent by a person is theirs. The
  items are shown by position: a new one goes at the end, `PATCH` with
  `after` moves one right after another, or first with `null`.
- **Never twice:** adding a text the list has (trimmed, in any case)
  answers the item to do (`200`, nothing changes); one ticked off is put
  back to do in its place (`200`); one the list remembers comes back as a
  new item with the text it had (`201`); `item_added` is sent for the last
  two. Only a text the list neither has nor remembers is a new item.
- **Remembered items:** an item ticked off is folded away 7 days after it
  was ticked off, or at once by "Remove what is done" (`POST
  /lists/{id}/clear`) and by removing it, into one row per text that the
  list remembers on disk (`GET /lists/{id}/remembered`: its text as last
  written, the section and quantity it had then, how many times it was
  folded away and when it was last ticked off, the most used first). At most 2,000 rows in a home: the least
  recently ticked off go first. An item removed while it was to do is not
  remembered. The 500 items of a list are those not folded away.
- **Undo:** a tick (`PATCH` that ticks it off), a removal (`DELETE`) and
  "Remove what is done" answer an `undo`, which `POST /lists/{id}/undo`
  takes for 30 s: the item as it was before the tick, the items removed
  back in their places, done as they were, and the remembered rows as they
  were. The core keeps at most 64 at once, the oldest dropped first.
- **A change sent late** (a phone that queued it) carries when it was made
  (`at`, at most now): the item was added then, or ticked off then. A tick
  always counts; a change to the text or due date made before the item's
  last change is passed over, and so is putting it back to do before it
  was ticked off, or adding again a text that was ticked off after.
- **A shopping list:** an item may have a `quantity` (a short text of at
  most 20 characters, as written: "2 kg", "3×") and a `section` (one of
  the list's); whom it is `for` is the field of every list (below), and
  on a shopping list an item is bought once, whoever it is for. Adding a
  text the list remembers without them brings back the section and
  quantity it had;
  `null` adds it with none. A list's `sections` (with its items, in their
  order) are the usual twelve (`produce`, `bakery`, `meat`, `dairy`,
  `frozen`, `pantry`, `sweets`, `drinks`, `household`, `care`, `baby`,
  `pets`, which the UI names in the reader's language) until `PUT
  /lists/{id}/sections` sets the whole set: at most 30, each with an icon
  and a colour of their sets, a name of its own (1 to 40 characters) where
  it is not one of the usual ones, never two of one name (trimmed, in any
  case: `name_taken`); a new one gets its id (`s_…`). An item or a
  remembered text in a section left out is in none from then on ("Other").
- **"I'm going shopping":** `POST /lists/{id}/trip` (a shopping list, the
  right to control it) makes the person signed in the shopper and tells
  the people in `tell` who may see the list, each by a notification in
  their language (quietly during quiet hours). Until the trip ends, an item
  someone else adds or brings back is told to the shopper, and to nobody
  else. It ends with `DELETE /lists/{id}/trip`, when the last item to do is
  ticked off, or 3 hours after it started; `trip_started` and `trip_ended`
  are sent (`by`: the shopper; who ended it, absent when it ended by
  itself). One trip at a time: another person's is `trip_running`; the
  shopper's own again tells the people added. `List.trip` says who and
  since when; whom they told only in the answer to the shopper's own
  `POST` (everyone who sees the list gets its trip). With `family` (an event's "I'm going
  shopping"), everyone who lives in the home and may see the list, but the
  shopper and the wall panels, is told too: "Amy is going shopping: add
  what you need", with "Open the list", which opens it. Each person hears
  it at most once an hour for one list, whoever goes; the core keeps who
  it told in memory, 1,000 at most, for an hour.
- **Commands for rules:** `add` (with `due` or `due_in`, and `quantity`), `mark_done` (the
  oldest item to do with that text), `reopen` (the last ticked off with
  that text), `remove` (the item to do with that text, else the last ticked
  off) and `clear_done`. Each does nothing when there is nothing to do it
  to, and says so in its evidence. The events `item_added`, `item_done` and
  `item_removed` carry `by` when a person or a wall panel did it (`u_…`,
  `pn_…`); "Remove what is done" and folding away send no `item_removed`.
- **To-do lists and chores** give an item more, each optional and in every
  kind of list:
  - **who it is for** (`for`, people's ids; `null` or none: anyone): one
    person (one tick, by anyone); two or more, on a to-do list or a list of
    chores, each of them, who tick off their own share (`shares`: who and
    when) of one item, which is done when everyone has; on a shopping list
    the first tick counts. A tick is the share of the person who ticks;
    `who` names another (on a wall panel, which asks "Who did it?", it
    must); putting back to do puts back that share. The shares start again
    when who it is for changes or the item repeats. At most 10.
  - **how it repeats in place** (`repeat`): an iCalendar RRULE that
    `homesm_ical` reads (`FREQ` daily, weekly, monthly or yearly, with
    `INTERVAL`, `UNTIL`, `BYDAY`, `BYMONTHDAY`, `BYMONTH`, `BYSETPOS`;
    not `COUNT`, at most 256 characters), by the calendar from the item's
    due date, which it then needs; or, with `after_done` (`FREQ` and
    `INTERVAL` only), that long after the day it was done. Ticked off, it
    records who and when (`done_by`, `done_at`) and moves its due date to
    the next one: the first day of its rule after both its due date and
    the day it was ticked off, so one long overdue is not due again at
    once, or that long after that day; a time of day stays. It stays to do,
    so the list never fills with copies, and is done only once its repeat
    has ended. Undo puts its date back; a tick sent late, made before the
    last time it was ticked off, is passed over.
  - **Important** (`important`, shown first), an **icon** (`icon`: an
    emoji or a sign of at most 16 characters) and a **part of the day**
    (`part`: `morning`, `afternoon`, `evening`), by which chores are
    shown.
  - **a note** of up to 500 characters, line breaks kept (the UI opens the
    addresses in it as links), kept on disk only, in the item's row: a
    list's items say `has_note`, and `GET /lists/{id}/items/{item}` reads
    it. Removed with its item (an undo brings it back), it goes when the
    item folds away.
- **More options** ([A52](../architecture.md#the-main-decisions)): what a
  person sets up with them, everyone who sees the list sees, and a change
  without them leaves it as it is (each field given replaces the item's,
  each absent stays):
  - **steps** (`step_list`, a `PATCH` sets them whole: one level, at most
    20, each a text of 1 to 200 characters ticked off or not), kept on
    disk in the item's row and read with it (`GET
    /lists/{id}/items/{item}`); a list's items say how many and how many
    are done (`steps`). When the item repeats, its steps are to do again;
    undoing the tick brings them back as they were.
  - **tags** (`tags`, at most 10 words of 1 to 32 characters without
    spaces, a `#` in front dropped, each once in any case).
  - **"show it N days before it is due"** (`show_before`, 1 to 366): to
    do and counted all along, out of the list's view and Mine until the
    home's day that many days before its date.
  - **stars** (`stars`, 1 to 10): whoever ticks it off earns them, a
    share's person or `who` on a wall panel, never a rule; putting it back
    to do or undoing the tick takes them back (not below none). A list
    keeps each person's (`List.stars`); each reader gets their own count,
    one who may configure the list (administrators included) every
    person's, anyone else none, so that no child reads a brother's or
    sister's.
  - **turns** (`rotate`: 2 to 10 people of the home, `every` `done`,
    `day`, `week` or `month`): whose turn it is is who it is for (`for`),
    the first person's from the day it is set; by the calendar the next
    person's turn comes at the home's midnight, else each time it is done
    whole (all its shares, or it repeated); undoing the tick puts the turn
    back. `null` ends the turns and leaves whom it is for.
  - **a price** (`price`, 0 to 1,000,000 in the home's currency, the one
    of its tariffs, to a thousandth) for what is on the list; the
    UI adds them up.
  - **a photo**, set and removed with `PUT` and `DELETE
    /lists/{id}/items/{item}/photo` (the right to control the list): a
    WebP, JPEG or PNG of at most 64 KiB as the page made it (413
    `too_large` above, `invalid` for anything else), at most 200 in a
    home's lists (`limit_reached`). It is a file of the data folder, never
    in memory or `home.db`; `photo` is its version, and `GET` with `?v=`
    is served for keeping, as a person's picture is. It goes with its item
    once an undo can no longer bring it back; a backup carries the photos,
    a home's package does not.
  - **stores** (`PUT /lists/{id}/stores`, the right to control the list):
    at most 10, each with a name of its own (1 to 40 characters, each once:
    `name_taken`) and the list's sections in the order of a walk through
    it, those left out following in the list's order. `POST
    /lists/{id}/trip` with `store` chooses one for the trip (`List.trip.store`).
  - **saved views** (`PUT /lists/{id}/views`, the right to control the
    list): at most 10, each named once, of the items for someone (`for`:
    `me`, the person looking, or a person of the home), with any of some
    tags, due when (`late`, `today`, `week`, `month`, `undated`); the UI
    works them out from the items it has.
  - **rewards** (`PUT /lists/{id}/rewards`, the right to configure the
    list): at most 20, each named once, with the stars it costs (1 to 999)
    and an emoji. Someone with enough stars, but those their other claims
    speak for (`too_few_stars`), asks for one (`POST
    /lists/{id}/rewards/{reward}/claim`, the right to control the list;
    `who` names the person: named by someone who may configure the list,
    anyone of the home, or chosen on a wall panel by its own person, there
    only a child of the home whom the panel's person sees, as a wish and
    the power hunt name one; anyone else who names someone other than
    themselves, and a panel naming a parent or another adult, is refused,
    `forbidden`, so that no phone asks in a sibling's name and no panel in
    a parent's; one claim of a reward each,
    `claim_waiting`; 20 waiting on a list), and everyone who may configure
    the list is told in their language. When `who` names someone else and
    the asker may not configure the list, `too_few_stars` says "not enough
    stars yet" with no count, so that trying a sibling's picture on a wall
    panel does not read their stars. One who may configure the list gives
    it or not (`POST /lists/{id}/claims/{claim}` with `approve`): given,
    its stars are spent; the one who asked is told; they may take it back
    themselves. A reward removed takes its claims with it. A claim names
    its person, so a reader gets the claims they made (`List.claims`), one
    who may configure the list every claim, anyone else none.
  - **templates** (`POST /lists/{id}/templates`, `GET`, `PUT` and `DELETE
    /lists/{id}/templates/{template}`, `GET /lists/templates` for every one
    of the lists the person sees): at most 10 on a list, named once, of
    at most 100 items, each with what an item added from it gets (its
    text, quantity, section, tags, Important, icon, part of the day,
    stars and price, checked as an item's are). They are kept on disk with
    the list and read only when used. `POST /lists/{id}/fill` adds a
    template's items (`template`, with `list` for another list's) or items
    given whole (`items`, such as one of the UI's own templates), each as
    the add field does: one the list has to do stays as it is, one ticked
    off or remembered comes back; once the list holds 500, the rest are
    skipped (`skipped`).
  A list's parts of More options (`stores`, `views`, `rewards`, `stars`,
  `claims`) come with its items and on the topic `list:<id>` with its
  sections when they change. Its `stars` and `claims` are filtered for
  their reader alike on every way out: each answer, the topic's first
  frame and its changes (for each connection) and the assistants'
  `read_list`. A home's package and backups keep every person's stars.
- **Today and Mine:** `GET /lists/today` answers every list the person
  sees, without its items, and the items to do that are due by the end of
  today in the home's time zone (overdue ones too) or are for the person,
  but for those whose share the person has ticked off: the soonest due
  first, those without a date after them, at most 200; an item kept out of
  sight until nearer its date is not Mine before then. The topic `lists` sends the same, then each
  item of those lists that changes (`{list, items}`, as `list:<id>`
  sends them), which the browser sorts into Today and Mine itself, and
  every list again (`{lists}`) when a list's kind or default changes or a
  list is added.
- **Reminders:** when an item falls due (at its time, or for a date at
  09:00 of that day in the home's time zone), a notification goes to the
  people it is for who may see the list and have not ticked off their
  share, else to everyone of the home who may change the list: one for
  each person and list, in their language (their own, else the home's),
  its title naming the list ("Due now on Jobs") and its message the
  items' texts, three at most and how many more. During the home's quiet hours, with
  `silent_notifications`, they arrive with the importance `low`, as a
  rule's do ([quiet hours](#quiet-hours)). An item added when it was due
  already, or falling due while the core is stopped, is not reminded of.
- **Assistants and chats** use a kind's default list when no list is named
  (when the one asking may not see it, the first of that kind they may), and
  every answer names the list: the MCP tool `read_list`
  ([MCP](mcp.md#tools)), which reads a list and says which, and a chat's
  `/buy` and `/list` ([messages](../modules/messages.md#commands-of-ones-own));
  their `/today` is the calendars' ([below](#calendars)).
  `/buy milk 2 l` adds each line after it to the default shopping list, the
  quantity read as the add field reads it (a number with a unit first or
  last), as the person whose channel the chat is (a chat of several
  people's adds as none of them, when one of them may change the list);
  `/list` answers what is to do on the default shopping list, or on the list
  named after it (its name, the beginning of its name, or a kind in the UI's
  languages), in the person's language, 30 items at most and how many more.
  A chat that is nobody's channel sees no list.
- **Written out and brought in:** `GET /lists/{id}/export` (the right to
  see the list) writes the list as a file named after it: `text` (a
  shopping list's unless `format` says otherwise), what is to do, one item a
  line as the add field reads it ("Milk, 2 l"), in the order of the shop
  under each section's name and a colon (the usual sections and Other in the
  reader's language, by the one rule of the language above, else the
  home's) when its items are in more than one; `ical` (a to-do
  list's and a list of chores'), every item held, those ticked off included,
  as an iCalendar to-do (`VTODO`, `homesm_ical`) in the home's time zone:
  its due date or time (a repeating one also starts then), its repeat
  (`RRULE`; one after it was done also `X-HOMESM-AFTER-DONE`, which other
  programs pass over), its note, Important as `PRIORITY:1`, the people it is
  for as attendees by name (`urn:homesm:person:<id>`, `PARTSTAT=COMPLETED`
  for a share ticked off) and, ticked off, `STATUS:COMPLETED` with when.
  `POST /lists/{id}/import` (the right to control it) takes a file's text:
  one that begins `BEGIN:VCALENDAR` is read as iCalendar's to-dos (the due
  date, else the start of one that repeats; a repeat the list takes, a
  `COUNT` as the day of its last time; the description as the note, at most
  500 characters; a `PRIORITY` of 1 to 4 as Important; attendees who are
  people of the home, by that address, else by name; `COMPLETED` as ticked
  off then; cancelled ones not read); any other as plain text, one item a
  line, a bullet, number or empty box before it left out and a line ticked
  off (`[x]`, `✓`) left out, on a shopping list its quantity read as the add
  field reads it ("2 kg flour", "Milk, 2 l", "Milk (2 l)") and a line ending
  in a colon ("Dairy:", or `## Dairy`) putting the lines after it in the
  section of that name in any of the UI's languages. The items are added as
  one change, written at once and sent to screens in one message, without
  an `item_added` for each, and never twice: a text the list has to do
  stays as it is, one ticked off comes back to do, one it remembers comes
  back with its section and quantity unless the file gives others. The
  answer counts what was `added`, what came `back`, what was there
  `already` (or in the file twice) and what was `left_out` (past 500, too
  long, ticked off in a text, without a text). At most 512 KiB a file and
  500 items read from it, and the list's 500 items.
- **Live:** the topic `list:<id>` sends the list with its items, then the
  items that changed, and `{id, removed}` for an item that left the list,
  and the list without its items (an object, not an array) when its
  sections or its trip change.
- **Kept** in `home.db` (`list` for the kind, the default, the sections,
  the trip and the parts of More options, `list_item`, `list_remembered`),
  written before a change is confirmed, and in a home's package (without a
  trip, rewards asked for or photos; who an item is for, who takes turns
  and whose stars they are under the people's new ids) and its restore
  from a backup with the list's device; the photos are files of the data
  folder, in every backup. The items are also held in memory, all but
  their notes, steps and photos; what the list remembers and its templates
  are read when asked for.
  One exact timer serves every list: the next item falling due, the next
  to be folded away, the next undo to end, the next turn to pass at the
  home's midnight and the next photo of an item gone to remove.
- **Limits:** 50 lists, 500 items on a list, 200 characters in an item,
  60 in a list's name, 2,000 remembered rows in a home, 64 undos kept for
  30 s each; 20 characters in a quantity, 10 people an item is for, 30
  sections on a list with 40 characters in a name, 50 people told of a
  trip, which lasts 3 hours at most, and the family told of a list once an
  hour a person (1,000 kept); 500 characters in a note, 256 in a
  repeat rule, 16 in an icon, 200 items in Today and Mine; with More
  options 20 steps on an item, 10 tags of 32 characters, 366 days before
  a date, 10 stars a chore, 10 people taking turns, a price of 1,000,000,
  a photo of 64 KiB and 200 in a home, and on a list 10 stores, 10 saved
  views, 20 rewards of 999 stars, 20 claims waiting and 10 templates of
  100 items, with 40 characters in each name.

## Chat kept in HomeSM

Chat is a conversation between the people of a home, kept in HomeSM, in
which the home itself takes part: automations write into it, and what
people say to the home can start automations
([rules](rules.md)). It is part of the core, with no process of its own, as
lists and calendars are; it is not a module. It needs no account beyond a
person's sign-in, no outside service and no internet; from away it works
wherever the home is reachable (Remote Link or a VPN). Nothing of it is paid
and nothing in it asks about a licence. Whoever holds the hub or its backups
can read the messages, and an administrator can set a person's password;
administrators cannot open, through HomeSM, a conversation they are not in.
There is no encryption between people
([architecture.md, "Chat"](../architecture.md#chat)).

- **Off until an administrator turns it on.** `GET /chat` answers the
  home's chat settings (`ChatSettings`); while chat is off it answers
  `{"on": false}` to anyone of the home, with `kept` while the home keeps a
  chat file from before (its messages are still there, and removing a
  person asks what becomes of theirs). `PUT /chat`, by an administrator of
  the home, turns it on or off and sets the keeping times. Turning it on asks
  nothing: it makes the home's chat file, Family, and one first message by
  the home (a line of the conversation, `welcome`, which each reader's page
  says in their language and which alerts nobody). In a building each flat
  decides for itself; chat is not turned on in a vacant flat or in the
  common areas (`409 conflict`), and a move-in starts with chat off and no
  chat file. Turning it on or off and the keeping times are a change of the
  home in the record of changes (`chat.changed`, subject `chat`, the home's
  id), undone like any; undoing a turn-on turns chat off and keeps the file.
- **How a page knows.** `System.chat` says whether chat is on in this home,
  and every open page follows it on the topic `system`, which carries it
  again when chat is turned on or off. `Session.chat` says whether this
  person has chat; when it may have changed (chat turned on or off, the
  person's rights or groups changed), the topic `menu` carries the menu
  again, and the page reads `GET /session` again.
- **What off costs.** A home that never turned chat on has no chat file, no
  row in any file, no task, no timer and no topic. Turned off again, it
  keeps its file, closed, and chat's one timer runs the night's expiry and a
  coming erase on it until it is empty or erased. A change of people,
  groups or rights made meanwhile is applied to the conversations when the
  file is next opened, before anything is served. A message that waited to
  be sent is refused and stays "not sent".
- **While chat is off** every chat route answers `409 chat_off`, except:
  `GET` and `PUT /chat`; `GET /chat/conversations`, which answers only the
  names of the asker's conversations; saving them
  (`/chat/conversations/{cv}/export`, `/chat/export`); erasing one's own
  messages (`DELETE /chat/mine`); a person's own chat settings
  (`/people/{id}/chat`); erasing the home's chat (`/chat/erase`); and what
  removing a person does to their messages (`DELETE /people/{id}`).
  Subscribing to `chats`, `chat_count` or `chat:<cv>` is refused with
  `chat_off`. Rules that use chat show the problem `chat_off`; they are not
  changed.
- **Who may use chat, and with whom,** is part of each group's and person's
  rights (`Rights.chat`, [above](#groups-of-people)). One check decides
  every chat action: may this person do this in this conversation now. It is
  built on the access check every request passes, so a person's hours, the
  home network only and an ended session close chat as they close
  everything else. A person without a sign-in has no chat and is not
  offered after `@`. Chat's routes and topics take a person's session
  only: a token of the kinds `tool` and `home_link` is answered
  `403 forbidden` on every chat route and topic, and an AI assistant's
  token `401 unauthorized`, as everywhere outside `/mcp/v1`. The phone app
  uses its person's session. The list of MCP tools is the same with chat on
  or off.
- **Nobody reads a conversation they are not a member of:** not a home's
  administrators, not the installation's, not a building's operator, not a
  token, not an AI connection. Administrators see that conversations exist
  only where they are members. A building's operator sees nothing of a
  flat's chat, not even numbers. Any `cv_` id the asker is not in, or that
  does not exist, answers `404 not_member`, on every route and topic.

**Conversations** (`ChatConversation`, `cv_` ids) belong to exactly one home
and are served on that home's connection only.

- **Kinds** (`kind`, an open set: a kind this version does not know is
  listed with its name and is not opened): `home`, Family, one in every home
  with chat on; `direct`, between exactly two people; `group`, with chosen
  people and groups of people. `own`, `notices`, `requests`, `neighbours`
  and `bridge` are reserved. `scope` is `home` (`installation` is reserved
  for a building's notices).
- **Members** (`ChatMember`): a person (`person`, `u_`), a group of people
  (`group`, `g_`: whoever is in it now, groups inside it included, worked
  out from the home's groups as rights are), `residents` (whoever lives here
  now, as presence counts them) or the home (`home`). The member's kind is an
  open set; `panel`, `flat`, `link`, `outside` and `assistant` are
  reserved. Its role is `member` or `admin` (who runs the conversation: may
  name it, add and take out members and change its settings; not the home's
  administrator), an open set with `reader` and `moderator` reserved.
  Members counted are the people in it, a group counted as its people; the
  home is not counted. Members are made of the home's people and groups, so
  a conversation's members are at most the home's 100 people and 32 groups,
  with the home and `residents`; a group conversation has at most 100
  members, counted as its people. `GET /chat/conversations/{cv}` answers
  its people as they are now (`people`, at most 100: each with their name,
  colour and picture, and whether they run it, `admin`) and the members; in
  a direct conversation whose other person was removed from the home,
  `people` holds that person too, `gone`, by the name the chat file keeps,
  so that its page and the overview name it alike. In a building, a person
  whose membership of the flat ended counts as removed from that home, and
  while they are a member of another flat they are named by their name
  now; once they are a member of the flat again they are in its direct
  conversations again, as one whose chat comes back is (below). While the
  other person is out of a direct conversation and of the home still (their
  chat `none`), `people` holds them too, `out`, by their name now, so that
  it is named by them and the lines of their leaving and coming back name
  them; they are counted nowhere until they are in it again. An answer
  that holds messages also names their writers who are no longer here
  (`ChatMessages.gone`). A group is shown as a group, and named as the way
  someone is in it, only to readers who may see that group, and otherwise
  as its people; a ready-made group nobody renamed has the name null among
  the members, with its `preset`, which the page says in the reader's
  language, as among the people one may talk with (below).
- **Family** (`home`): its members are the home, `residents`, and the people
  and groups an administrator adds. Someone who starts to live here later
  joins from that day ("Bob joined"). An administrator may take a person out,
  and that holds when the person's role changes again
  (`ChatConversation.left_out`). When two people who live here may not be in
  one conversation, the one whom the other's `with` does not name is left
  out (the lodger whom the children's list does not name, never the child);
  where each leaves the other out, the one who came to live here later. The
  home's administrators are told who was left out and why by a notification
  of the core's own, in each one's language, which names the people and
  holds no message's words; nothing of it is told while chat is off. The
  conversation's header lists them too, for who runs it (`left_out`): the
  people left out or taken out who still live here, each with their name,
  since they are no members.
  Turning chat on never fails because of it. The home's administrators who
  are members run it: they are the people marked `admin` in its header. Its
  `name` is null until an administrator renames it, and the UI shows
  "Family" in the reader's language. Nobody leaves Family; they mute it.
- **A direct conversation:** one for each pair, found again when either
  starts it. Nobody runs it; each removes only their own messages. It gains
  no third member (`409 conflict`): that is a new group. The home is never
  in one.
- **A group conversation:** its members are people and groups of people, and
  the home when who runs it adds it. Its `name` has up to 40 characters;
  without one the UI shows its members' first names. Whoever makes it runs
  it; when that person leaves, the member longest in it, in their own name
  or through a group, runs it.
- **Who may talk to whom is checked for every member.** Two people may be in
  one conversation when neither one's `with` leaves the other out. A
  conversation is never made or widened into one that holds two people who
  may not talk to each other: not by hand, not through a group, not by
  someone starting to live here. Whoever would join such a conversation is
  not added, and the answer names them (`not_added`: who, by their name, and
  with whom they may not talk), for who runs it to see "Bob was not added:
  Bob and Ted may not talk". Who could not be added when one of a group
  conversation's groups or the residents grew, because they may not talk
  with a member or the conversation has its 100 people (then without
  `with`), is named in its header for who runs it (`not_added`) while they
  still have that way in, as Family's left-out people are (`left_out`). A
  narrowing of rights takes people out of the conversations it now forbids,
  at once: of two members it forbids, the one whom the other's list does not
  name. A direct conversation between them stays for both to read and takes
  no new message (`read_only`; `409 conflict` for one sent). A person whose
  chat becomes `none` is out of every conversation at once; their direct
  conversations stay for the other to read and take no new message while
  they are out (`read_only`, `409 conflict` likewise). They come back
  through a group or the residents when they have chat again, and by name
  only when someone adds them again; into their direct conversations they
  come back at once, as they were in them (their start and read mark kept,
  since nothing was written there meanwhile), with the line "Ted joined",
  and starting one again finds it with them in it.
- **Starting one:** `POST /chat/conversations` (`ChatConversationNew`) with
  a key the client made (`client_id`, 128 random bits), `direct` with one
  other person, or `group` with people and groups of people and an optional
  name. A direct conversation found again answers `200`, a new one `201`; the
  same key from the same person answers the conversation it made. A
  conversation found again is answered as it is (a direct one that became
  `read_only` too) before the right to start a new one is asked. A new one
  needs `Rights.chat` `full`; with `invited`, only a direct conversation
  with an administrator of the home (`403 forbidden` otherwise), and a
  direct one only with someone the asker may talk with or an administrator
  of the home, with whom everyone who has chat may start one, whatever
  `with` says. The people and groups the asker may be in a
  conversation with, with their names, colours and pictures, and whether
  each is an administrator of the home, are `GET /chat/people` (`403
  forbidden` for a person without chat): a group only
  when the asker may see it, a ready-made group with the name null until
  someone renames it, as a group's own name is. The home is not offered
  there; it is added with the members. Chat names whom a person may talk
  with and the members of their conversations by chat's rights: the rule
  of who learns the calendars' people
  ([People and presence](#people-and-presence)) does not apply to chat. A
  person's picture version (`picture`, in `GET /chat/people`, a
  conversation's `people`, the overview's faces and search's `people`) is
  given only where `GET /people/{id}/picture` serves that picture to the
  reader.
- **The asker's conversations:** `GET /chat/conversations` answers each as
  the topic `chats` sums it up (`ChatSummary`); while chat is off, their ids,
  kinds and names only.
- **One conversation:** `GET /chat/conversations/{cv}` answers it whole:
  its name, members, its people as they are now (at most 100), each with
  whether they run it, read marks, pins, settings, its
  newest number, its epoch and the asker's start and alert setting. With it
  goes what "Who reads this" shows: whether the home is in it and what it
  hears, the automations that listen or write there (`automations`: by name
  for a person who may see rules, else how many; an assistant's drafts are
  not among them until a person approves them), and whether words may be
  passed on. A person who may see rules is an administrator of the home or
  someone with `configure` for it. `PATCH`, by who runs it, changes its
  `name`, what the home hears (`home_hears`) and whether automations may
  pass on what is written here (`pass_on`); each change is a line of the
  conversation.
- **Members:** `POST /chat/conversations/{cv}/members`, by who runs it, adds
  people, groups of people and the home (`ChatMembersNew`); `earlier` shows
  the people added the messages from before they joined, and the
  conversation says "Earlier messages were shown to Bob". A group is added
  only by who runs it and only one they may see. `DELETE
  /chat/conversations/{cv}/members?member=` takes one out (`residents` is
  never taken out of Family: `invalid`) and answers the conversation as it
  is now; a change that takes the asker out too (the group they were in
  by, or themselves) is made and answered `204`. `POST .../leave` leaves a
  group conversation (`409 conflict` for Family and a direct one). Each
  change of who is in it is a line of the conversation ("Bob joined", "Bob
  joined through Guests" for members who may see the group, "Bob left";
  the home added and taken out, `home_added` and `home_taken_out` with who
  did it), which only its members see; no activity entry names it. A
  change of its members that moves nobody in or out (a group added whose
  people are all in it already, a group taken out or removed from the home
  while its people stay in another way) writes no line and takes a number
  of its own, with the header, as every change does. So does a person or a
  group renamed in the home, in every conversation whose header shows the
  name (the person among its people, out of it or not added; the group
  among its members), so that a page that holds it shows the new name.
- **A new member reads from when they joined:** each person has a start
  (`start`), the number from which they read, set anew at every join,
  through a group too; one of a direct conversation's two who comes back
  into it keeps theirs. When a group's people change, each new person gets
  their own start, written into the conversation right after. When the
  home's chat file is closed, this is written when the file is next opened,
  before anything is served. An administrator who changes groups can enter
  a conversation that way, and is seen doing it: whoever joins through a
  group reads nothing from before.
- **Being out is told.** A person who leaves or is taken out, by hand,
  through a group, by losing their sign-in or by being removed, gets that as
  the last thing on the conversation's topic (`out`). A request for the
  conversation then answers `404 not_member`. The client deletes its copy
  of it, what waited to be sent there and its unsent text, clears its
  notifications for it and says "You are no longer in Trip". Coming back
  starts with an empty copy; a client that missed being out is answered
  `reset`. A person removed from the home, or whose sign-in is taken away,
  is out of every conversation at once; their messages stay under their
  name, marked "no longer here", unless erased. A direct conversation stays
  for the other person to read, and takes no new message (`read_only`), for
  good once they were removed from the home.
- **What the home hears** (`home_hears`, in each conversation the home is
  in): `mentions` (the default: messages with @Home and replies to the
  home's messages) or `everything`. A message is said to the home when it
  mentions the home or replies to one of the home's messages; only then, or
  with `everything`, can it start an automation
  ([rules](rules.md)). The conversation always shows it at its top.
- **Passing on** (`pass_on`, off from the start): "Automations may pass on
  what is written here". Changing it is a line of the conversation, which
  says that words passed on are no longer chat's to erase; turning it off
  checks the home's rules again ([rules](rules.md)).

**A message** (`ChatMessage`, `m_` ids) is written by a person or by the
home.

- **The body** is plain text, line breaks kept. A message may have a
  picture and no words; with words they are 1 to 4,000 characters, at most
  16 KiB as stored (`invalid` with the field otherwise). No markup
  language; emoji are the keyboard's.
  It is a list of typed parts (`ChatPart`), at most 50: `text` (words),
  `person`, `group`, `everyone` and `home` (a mention, by id), `value` (a
  number with its unit, a duration, an instant, a time of day or an option,
  written by automations only), `link` (an `http` or `https` address the
  client found in the text; no preview is fetched) and `ref` (one of the
  home's own things, below). A part's kind is an open
  set: each part has words to show where it cannot be drawn (`alt`), and a
  kind a client does not know is shown by its `alt`.
  The core works out the `alt` of a mention, of a `value` and of a `ref` for
  each reader and from what they may see, and never stores one a client
  wrote.
  It says in the reader's language (the one stored for them, else the
  installation's, else English, the same on every route, on the event
  connection and in alerts) only its own few words: the home (`@Home`),
  `@everyone`, "a group", "a list" and the ready-made groups nobody renamed, by
  their preset as the interface names them (`@Young ones`); a person and
  any other group are named by their names. A value is written the
  [reader's way](#language-and-region): a number with its unit, a
  temperature in theirs, a time of day by their clock, an instant in the
  home's time zone, a duration in hours, minutes and seconds (`h`, `min`,
  `s`), an option by its id; pages draw values themselves from the part.
  A group's name goes only to readers who may see the group; to others the
  part says "a group", without its id. A person writes only the kinds
  `text`, `person`, `group`, `everyone`, `home`, `link` and `ref`
  (`invalid` for any other), naming only ids that exist and that they may
  name. Sizes are checked before a request is parsed. Text is always drawn
  as text; no page builds markup from a message.
- **A mention** is chosen in the writing field and stored as an id; names
  found in text mention nobody. Who a mention alerts is worked out once,
  when the message is stored, and kept with it: a group's mention alerts its
  people who are members and adds nobody; `everyone` means the
  conversation's members, and in a conversation of more than 20 members only
  who runs it and the home may use it (`403 forbidden`). At most 20 mentions
  in a message. An edit alerts only the people it newly mentions.
- **Links to the home's own things** (`ref`): a message may link up to 5 of
  the things of the conversation's home, and needs no words then: a list
  (`to: list`, its `id`), a device (`to: device`, its `id`, and a `part` when
  one part of it is meant), a calendar's event (`to: event`, its `id` and
  `calendar`, and the `occurrence` when one of a series is meant: the ids a
  `TimeItem` has), a room, a floor or a zone (`to: place`, its `id`), or a
  routine, a scene or an automation (`to: routine`, `scene` or `rule`, the
  document's `id`). The message keeps what the thing is and its ids, never its
  name or what it holds: its `alt` is the name it has now, for a reader who
  may see it now, and a client draws the rest from what that reader's own
  topics carry. An event's part also says when it is now (`starts`, `ends`,
  `all_day`, as a `TimeItem` does), so that a client can show it without
  reading its calendar; a client that shows one reads the message again when
  the topic `calendar` says that its calendar changed. An automation's part
  says whether it is on (`on`); the topic `rules` says when it, a routine or a
  scene was saved or removed. Who sees an event is
  who sees its title: a private event, and a calendar shown as busy times
  only, are not seen. A place, a routine and a scene are for whoever may see
  anything in the home, an automation for whoever may see rules (an
  administrator, or `configure` for the home); an assistant's draft is none
  until a person approves it. For a reader who may not see it the part says
  what it is, "a list" or "an automation", without its ids and times; a thing
  removed since reads so for everyone. That holds
  on every way a message goes out: an answer, a page, a live change, an
  alert, the first line of a reply, of a pin and of the overview, a search
  (which finds a thing's name only for who sees it) and a saved file. A
  writer links only what they may see themselves; a link to anything else is
  refused as one to an id that does not exist is (`invalid` with `/parts`).
  A message found stored by its key, and an edit, keep a link they have
  already, whether its writer still sees the thing or not. Linking gives
  nobody a right to the thing. In plain words (a line, an alert, the saved
  text) each link stands on a line of its own below the message's words.
  Automations read a message without its links, since they may pass its words
  on ([rules](rules.md)).
- **A reply** (`reply_to`) names one message of the same conversation; the
  message carries that one's writer and first line as it is now, at most
  100 characters (`reply`), or that it was removed, with none of its words.
  There are no threads; the field `thread` is reserved for them and is never
  set.
- **Writing:** `POST /chat/conversations/{cv}/messages` (`ChatMessageNew`)
  with the parts, a `reply_to`, a picture uploaded before (`picture`), a key
  the client made (`client_id`, 128 random bits) and, for a message that
  waited on the device (written while the home could not be reached, not
  sent at its first try, or first sent a second or more after it was
  written), how long it waited (`waited`, at most 7 days); a message sent
  at once carries none. A new message answers
  `201`. The same key from the same writer in the same conversation answers
  `200` with the message stored, or its mark if it was removed since; the
  key is checked for 8 days, or for the home's keeping time of messages
  when that is shorter (the night takes a message's key with it), and a
  retry later than that is refused, as is a message that waited more than
  7 days or longer than that keeping time, so that nothing is stored twice
  (`409 conflict`). A reply may name a message that still waits on the same
  device by its key (`reply_to_key`). Beside the message's time (`at`, when
  the core stored it, never earlier than the newest `at` of its
  conversation), the core stores `written` for a wait of a second or more:
  now, less `waited`, so that neither clock's error counts; `written` is
  only shown ("written 14:00, arrived 14:35", and the one time where both
  read the same). A message is acknowledged after it is on the disk. A
  page in panel mode sends the wall panel it is written at (`via`,
  [below](#wall-panels)); such a message gives nobody's rights, starts no
  automation and answers no button. It is changed or removed there
  (`?panel=`) within its 5 minutes only by the sign-in that wrote it there:
  another member's request that names the panel gains nothing
  (`403 forbidden`).
- **Editing:** `PATCH .../messages/{m}`, by its writer, at any time, with the
  new parts and the wording it was made from (`wording`, the number at which
  the message's words were last set). It is refused only when the words
  changed meanwhile: `409 conflict`, with the message as it is now
  (`error.current`); a reaction, a pin or an answer in between refuses
  nothing. The message then shows "edited" with the time of the last edit
  (`edited`). Earlier wording is not kept. An edit to the wording the
  message has answers it as it is.
- **Removing:** `DELETE .../messages/{m}`, by its writer at any time, and in
  Family and in a group by who runs it for any person's message. What stays
  is a mark in its place (`removed`, with who removed it: "Amy removed a
  message", and, to its writer, the key it was sent with): no words, no
  picture, no reactions; its picture's file is deleted at once. A message
  by the home is removed for everyone only by an administrator of the home
  who is a member, or by the person whose words it holds (`source`).
  Removing what is removed answers the mark. A removed message may already
  have been read, and may remain in a backup made before; the UI says so.
- **Remove for me:** `PUT .../messages/{m}/hidden` hides a message of the
  home for the asker on all their devices, `DELETE` brings it back
  (`invalid` for a person's message). Neither ends an automation's wait.
- **Reactions:** `PUT .../messages/{m}/reactions` with one emoji (at most 32
  characters), `DELETE .../reactions?emoji=` takes the asker's back; one of
  each emoji from a person, at most 12 different ones on a message
  (`limit_reached`, `limit` `chat_reactions`). The UI offers 👍 ❤️ 😂 😮 😢
  🙏; the rest come from the keyboard. Taking back a reaction that is not
  there answers the message as it is. Reactions alert nobody and start no
  automation.
- **Pins:** `PUT .../messages/{m}/pin`, by any member, with a JSON body
  that holds an optional end (`until`: `tonight`, midnight in the home's
  time zone, or a date, at whose end the core takes it down; `{}` pins it
  until someone takes it down), `DELETE` takes it down; at most 5 in a
  conversation (`limit_reached`, `limit` `chat_pins`). Pins are shown at the
  conversation's top and on the Chat card. Taking one down at its end is a
  change like any other. Pinning alerts nobody.
- **Buttons:** only the home's messages have them, at most 3 as a
  notification has, each giving an answer or running a routine, with a
  label of up to 30 characters. People cannot write them. A button's id is
  what a notification's action id is: the answer's id, or
  `routine.<routine id>` for a routine's button (`ChatButton.id`). `POST
  .../messages/{m}/answer` with that id presses it, which decides one of
  three ways. It counts: the message shows who answered and what
  (`answers`: "Amy: I will"), and a second answer by the same person
  answers the message as it is, while every press of a routine's button
  runs the routine again with the person who pressed it, as its pace and
  mode allow, the message showing their press once. It is refused, from someone whose answer
  does not count (`403 forbidden`), and the wait goes on. Or its step no
  longer waits, because its wait ended or its run did not survive a restart
  (`409 conflict`, with the message as it is now in `error.current`): its
  buttons are then settled as "no longer asked" (`no_longer_asked`), a
  change with its own number, the answers' buttons gone and a routine's
  staying for its 7 days; nothing looks for such buttons at a start. Two
  answers stored in the instant a wait ends, of which one counted, stay as
  written. Buttons an automation waits for go when its wait ends, and a
  press of one of them answers `409 conflict`; a message whose wait ended
  as it was written (nobody whose answer counts is a member) is written
  with them settled so, `no_longer_asked`; a routine's button on a
  message nothing waits for works for 7 days (`buttons_until`). Pressing a
  routine's button runs the routine with the person who pressed it as the
  run's person, and does not end a wait.
- **What the home did with what was said to it** (`handled`, under a
  message said to the home): `done` (with the rule's name for a person who
  may see rules, as above), `nothing` ("Home has nothing for this"),
  `not_allowed` or `too_late` (it waited more than 10 minutes). It is part
  of the message, set as a change of the message with its own number, as a
  reaction is; it holds no words, alerts nobody and starts nothing.
- **A message of the home** names the run and the step that wrote it
  (`cause`), and, when it holds a person's words, that person and the
  message they came from (`source`): it goes with that message, removed or
  erased in the same step, with its own mark and number; one written after
  that message was already removed or erased is stored removed at once,
  with that message's mark and a number of its own. Words passed on
  into another conversation are no longer chat's to erase. Its `kind`
  is `text`, or `system` for a line of the conversation ("Bob joined", a
  setting changed: `system`, with the event and who), an open set with
  `notice` and `voice` reserved. The author's kind is `person` or `home`, an
  open set with `panel`, `assistant`, `bridge`, `link` and `operator`
  reserved; `origin` (the outside service and its own id for a message) is
  reserved and never set.

**Pictures** (`cp_` ids): one per message, from a person (camera or gallery)
or from an automation (a camera's still).

- **From a person:** the page makes the picture anew, at most 1,600 px on
  its longer side and 512 KiB, with a small form of at most 320 px on its
  longer side and 16 KiB; making it anew leaves no location or device data
  in it. `POST /chat/pictures` takes both (`picture` and `small`,
  `multipart/form-data`) before the message is written. The core takes JPEG,
  PNG and WebP by their first bytes, never by the name or the stated type;
  refuses a file that still carries location or device data, another type
  (`invalid`), or one too large (`413 too_large`); and changes no byte.
  Every refusal of an upload that is signed in, whose announced length is
  within the bound (536 KiB: the two pictures' 528 KiB and 8 KiB of the
  form's own) or that announces none, is answered once the rest of its body
  is read, to the bound at most, within the upload's minute and the 30 s
  without a part that the core's listeners wait: those made before the body
  is read too (the rights, `403`, a wall panel's among them; a body that is
  no form; 2 at once, `429` with `retry_after_s`, and 5 unused, `429`; the
  disk's room; `chat_off`), so that the page reads each
  answer whole. A request with no session (`401`) and an upload whose
  announced length passes the bound are refused on their headers alone,
  the body not read, and their connection may close before the client reads
  the answer. It reads an upload as a stream, never whole in
  memory, refuses one that has not arrived whole within a minute
  (`bad_request`), answers one whose body sends nothing for 30 s `408
  body_stopped` at once, as the API answers every body that stops, and
  takes at most 2 at once in the installation (`429
  limit_reached`, `limit` `chat_uploads`, with `retry_after_s`). It keeps at
  most 5 unused ones for a person (`limit_reached`, `limit` `chat_uploads`),
  each deleted when unused for 10 minutes, and all of them when chat is
  turned off; unused ones count toward their home's pictures until used or
  deleted. A message takes one of its writer's own that is not used yet
  (`invalid` with `/picture` otherwise).
- **A camera's still** is kept as the camera's module gave it, a JPEG of at
  most 2 MiB, copied as a stream into the conversation's folder without its
  location or device data: its APP1 blocks of Exif and XMP are left out as
  it is copied, and no other byte is changed. It has no small form: clients
  show it scaled. It follows its message: the message
  is stored at once, its attachment `coming` (`ChatAttachment.state`), with
  no id yet. The picture arriving, at most 11 s later, is a change of the
  message with its own number, which gives the attachment its id. A camera
  that did not answer leaves the attachment `no_answer`, also a change with
  its own number, and the message says that the camera did not answer; so
  does a still that is not kept: larger than 2 MiB, or no JPEG. A still
  that arrives after chat was turned off opens no chat file and is left
  `coming`; stills left `coming` so, or by a stop, say `no_answer` when
  chat is turned on again or at the next start, each a change with its own
  number.
- **Served** only to the conversation's members: `GET /chat/pictures/{cp}`
  and `.../small`, as a download that a browser never runs: its fixed type,
  `X-Content-Type-Options: nosniff` and `Content-Security-Policy:
  default-src 'none'; sandbox`. A picture the keeping time took away answers
  `410 not_found`, and the message says "picture no longer kept"
  (`ChatAttachment.gone`). Anything else answers `404 not_found`, never
  whether it exists: a picture of a conversation the asker is not in, from
  before their start, removed with its message, not yet in a message, or
  still coming; and the small form of a camera's still, which has none,
  also once the keeping time took the still.
- **A camera's still is shown only to members who may see that camera now.**
  To the others it is `403 forbidden`, and the message says "a picture from
  a camera you cannot see", without the camera's name
  (`ChatAttachment.hidden`): on both picture routes, in a pin, on the Chat
  card, in a saved file and in the text a screen reader reads. On a wall
  panel (`?panel=`) a still is shown, to a sign-in that may see the camera,
  only when the camera's card is on the screen the panel shows: when the
  panel's own layer or the home's layer saved for everyone names it, each
  by its layout for a wall panel when it has one, less what the panel's
  layer, or the home's layer itself, hides; where neither is saved (the
  page makes the screen), the panel shows the stills of every camera its
  sign-in may see. The core reads the saved layers and makes or merges no
  screen. A panel that is no wall panel of the home shows none. A
  message's attachment does not depend on the panel: at a wall panel a
  message may name a still that the picture routes refuse there, and the
  page shows it as a picture from a camera it cannot see.

**Order, catching up, sending once.**

- **One counter for each conversation,** `seq`. Every change in the
  conversation takes its next number, given by the core in the step that
  stores it: a message written, edited, removed, reacted to, answered,
  pinned or unpinned; the mark under a message said to the home set
  (`handled`); a camera's still arriving, or its camera not answering; a
  member joining or leaving, and any other change of its members (a group
  added or taken out, with its line or without one); a setting changed;
  what the keeping time and the limits take away (`expired_before`
  moving). A message has `place` (the number it was written with) and
  `rev` (the number of its last change). Read marks, starts, `since` and
  `expired_before` are all such numbers; moving a read mark takes none. A
  conversation shows its messages in the order of their places; a message
  not yet stored is shown below all stored ones.
- **A page** (`GET /chat/conversations/{cv}/messages`, `ChatMessages`): the
  newest messages, or those before a place (`before`), or those around one
  message (`around`); 50, at most 100 (`limit`); `more` when there are
  older ones.
- **What changed** (`since`): every message whose `rev` is above it, as it
  is now, a removed one as its mark; at most 500 and 256 KiB, with `more`
  while more is left, and always the highest number the answer covers
  (`upto`), which the client takes as the last it has. No log of changes is
  kept: the answer is the present state, so asking twice changes nothing.
  While an answer has `more`, the client asks for the next part at once and
  holds that conversation's live changes; after the last part it applies
  those above `upto`. Numbers an answer covers count as received.
- **Every answer** carries the conversation's header whole (`conversation`:
  name, members, who runs it, read marks, pins, settings), the file's
  `epoch` and `expired_before`. An answer that holds one message (writing,
  editing, removing, reacting, answering a button, `GET .../messages/{m}`)
  is the message with the epoch (`ChatMessageAnswer`); a pin's answer is the
  conversation's pins with it (`ChatPins`).
- **What the keeping time and the limits take away** is always a
  conversation's oldest places, up to one place, `expired_before`. Moving it
  is a change with its own number, which the core sends to the connections
  that hold the conversation with the header and `expired_before`
  (`ChatChange`), and a client drops what it holds from before it. The
  conversation keeps its newest number, so taking messages away never moves
  it back, also when its newest messages or changes go.
- **The epoch.** A chat file has an id of its own (`epoch`), made new when
  the file is made (turning chat on, after an erase) and when it is
  restored. Every answer and every live change of chat carries it, except a
  writing mark, which is only shown. A client
  whose `since` is below `expired_before`, below its person's start in the
  conversation, or above the conversation's newest number, or whose epoch
  is another (`epoch` in the request), is answered `reset` with the newest
  page: never a silent gap. It drops its copy, loads again, and shows what
  its person wrote that the home no longer has as "not sent": after another
  epoch, its person's messages whose key (`client_id`) the newest page does
  not hold and that are newer than that page's oldest message; in the same
  epoch none.
- **How a client applies what it gets:** a message only when its `rev` is
  higher than that of the copy it holds; never two messages with one id; a
  live change whose number is not above the last one applied is dropped and
  is no hole.
- **Removing what is removed,** taking back a reaction that is not there, a
  second answer to a button by the same person and an edit to the wording
  the message has, all answer with the present state.
- **A page that loses its connection** keeps what its person writes, at most
  100 messages for 7 days, in the device's storage, and sends them in order
  when the home answers again, each with its key and how long it waited.
  Only new messages wait; editing, removing, reacting, pinning and answering
  need the home. No answer, a server's fault (`5xx`) and `429` are not
  refusals: the same message is sent again with the same key, and nothing
  after it goes first. A sign-in that ended (`401`), the person's hours
  (`outside_hours`) and the home network only (`home_network_only`) are no
  refusals either: the messages wait and go when the person is signed in or
  allowed again, within the 7 days. Any other refusal leaves that message as
  "not sent", and the rest go on; a waiting reply to a refused message is
  held as "not sent" too.

**Read marks, writing marks, counts.**

- **A read mark** (`POST /chat/conversations/{cv}/read` with `seq` and the
  `epoch` it was read in, `204`): one for a person and a conversation; the
  home has none. It starts at their start and only moves forward; one of
  another epoch is dropped, and one beyond the newest number is stored as
  that number. It is written at the core's minute, every mark that waits in
  one step, and at an orderly stop; one moved in the last minute may be lost
  in a power cut. Moving it corrects at once the overview and the count on
  that person's other devices and clears the phone's notification for the
  conversation. It goes to the connections that hold the conversation as
  the message `read`. A page in panel mode moves none: a read mark sent
  with `?panel=` is answered `403 forbidden`.
- **"Seen"**: the read marks (`ChatConversation.read`) of conversations of
  at most 20 members, for the faces under a message. A person's setting
  "Show others when I am writing and what I have read" (`show_marks`, on
  from the start) turns both off for them: their marks are not sent, and
  they get no one's. No receipt is kept for each message and reader.
- **A writing mark** (the client op `typing`, at most once every 3 seconds
  from a person; one that comes sooner is dropped): the core passes it to
  the connections that hold `chat:<cv>` as the message `typing`, with how
  long to show it (`ttl_ms`, 6,000, counted from when it arrives), and keeps
  nothing. One for a conversation the connection does not hold is dropped. A
  message from that person clears it. It is never stored, never pushed and
  never given to an automation, and none is passed in conversations of more
  than 20 members.
- **Unread** is the number of messages after a person's mark, written by
  others or by the home, not removed, not hidden, not the conversation's own
  lines; counted up to 100, and shown as "99+". Mentions of the person are
  counted apart. A message written at a wall panel as someone chosen under
  "Who is writing?" counts as read for the person chosen too, as it shows
  them as its writer: it is in neither their unread nor their mentions.
  Counts are kept with the home's open chat file while one of the person's
  connections holds the overview or the badge, and moved by each change.
  They are counted from the file when it opens (when first needed after
  that) or a mark moves back, and for one conversation where what is kept
  cannot follow a change, such as the night's taking away; a new message
  never makes them counted again.

**Alerts.** A chat message is not a notification: a person's message, a
mention or a reply is never written to the notification inbox. The core's
own notices about chat (a coming erase, the disk running short, a shorter
keeping time, people left out of Family) are notifications that name no
message and hold no words. Where the core itself writes words of chat (a
part's `alt`, the name Family where it names it, a ready-made group's name
while nobody renamed it, the line for a picture
and for a camera's still the reader may not see, what an outside channel
is told, the notice of who was left out of Family), it writes them in the
reader's stored language, else the installation's, as the interface speaks
it ([Languages](#languages)), English for any other: the same
on every route, on the event connection and in alerts, so that a message
reads the same everywhere.

- **Each person's setting for each conversation**
  (`PATCH /chat/conversations/{cv}/mine`, `ChatMine`): `alerts` `all`,
  `mentions` (mentions and replies to the person) or `none`, and a mute
  until a time the page chose (an hour, tomorrow morning) or until turned
  back on (`muted`). From the start: `all` in direct and group
  conversations; in Family, `all` when it has up to 6 members when the
  person joins, else `mentions`. A start value is the person's from then on
  and does not change as the conversation grows.
- **A muted conversation alerts nobody, whatever the message.** What must
  reach a person whatever they muted is a notification (`notify`), which no
  mute touches. During quiet hours, where the home has notifications arrive
  silently, chat alerts arrive silently too (`quiet`).
- **At home** an alert reaches the person's open pages and the phone app's
  connection as the message `chat_alert` (`ChatAlert`), on every
  connection of the person in the installation, naming the home, as a
  notification does, whatever topics the connection holds; never to the
  writer (a message written at a wall panel as someone chosen under "Who
  is writing?" alerts neither the sign-in's person nor the person chosen,
  whom the message shows as its writer), never for a message the person
  has read (a read mark that waits to be written counts) or from before
  their start, and never to a page in panel mode
  ([below](#the-event-connection)). A page leaves out its own
  browser alert for a conversation it really has open (a Chat card does
  not count), and the phone app decides by the page's address. Each
  connection is judged as a request from where it was opened: the person's
  hours, the home network only, their sign-in. It carries everything a
  phone needs to show it without asking: the home, the conversation and
  its name as this reader sees it, its kind, the message's id, place and
  the epoch, the writer's kind and name as the message shows them (written
  at a wall panel, the person chosen under "Who is writing?" when one was,
  else the sign-in's person), the words as this reader may see
  them cut to 300 characters (a picture without words as "a picture", a
  camera's still they may not see as "a picture from a camera you cannot
  see"), whether it has a picture, why it alerts (`why`: `all`, `mention`,
  `reply`, a message of the home that replies to the person's among the
  replies), whether it arrives silently (`quiet`), and the time.
  The message `chat_clear` (`ChatClear`), to the same connections, with the
  home, the conversation and a place, says that the person's alerts of the
  conversation up to that place are settled: their read mark moved on any
  device, they are out of the conversation, or a message they had not read
  was removed or erased. The phone shows one
  system notification for each conversation, gathering its messages, and
  none while that conversation is open on it. In a building, where event
  connections are limited, someone without one gets no alert at home; their
  counts wait for their next connection.
- **Told through an outside channel, without the words:** a person may have
  mentions and direct messages told to one of their outside channels
  (`ChatPersonSettings.channel`, one of `/people/{id}/channels`; off from the
  start). What goes out is "Amy wrote to you in Family", in the person's
  language, never the words. It goes for a message that alerts them, only
  while they have no event connection open that could have shown it (a
  page in panel mode shows none), and judged as away: someone held to the
  home network gets none. It never goes during quiet hours where the
  home's notifications arrive silently then, and at most once in 10
  minutes for a person and a conversation. The channel gets the whole
  line; it is in no entry of the activity log, and its operation carries
  no `text`, on the topic `operations` too.
- **Before every alert that leaves the core** it checks that the person may
  use HomeSM now: their hours, the home network only, their sign-in. A
  guest whose hours ended gets nothing.

**A person's own chat settings** (`GET`, `PATCH /people/{id}/chat`,
`ChatPersonSettings`, while chat is off too): `show_marks`, `channel` and
`view`, how the person's conversations are drawn on every device of theirs
(`bubbles`, each message as wide as its words, their own on the right, as
from the start and left out of the answer; `standard`, each message a row
across the page, kept and answered once they choose it); and, to read,
who last set their password or turned off their second step, when
someone else did, and when (`reset`, from the record of changes:
`person.password_set`, `person.second_step_off`), which the person's Chat
says at their next sign-in after it. It is answered until the person
acknowledges it (`reset_seen` in the `PATCH`), then no more until the next
time someone else sets their password or turns off their second step.
These settings are the person's alone: no administrator reads or changes
them (`403 forbidden`). Their row in `home.db` is made only once they
change one, or once someone else sets their password or turns off their
second step while chat is on in a home of the installation: that notice is
copied into it when it is recorded and kept until they acknowledge it,
however the record of changes is trimmed.

**Home: notifications in Chat.** With chat on, a person whose chat is not
`none` sees their notifications as the first row of Chat, "Home": a page
drawn as a conversation, in which each notification is a message by the home
with its title, words and buttons. Notifications then leave that person's
menu ([above](#menus-and-presets)). No route is added for it: the row is
drawn from `GET /notifications`, `POST /notifications/{id}/answer` and the
connection's message `notification`, exactly as the Notifications page is,
and nothing more is stored, held or sent.

- **One place on the screen, two stores underneath.** Notifications keep
  their own store, routes, live message and rules: how long they are kept,
  importance, quiet hours, the outside channels, buttons, answers and an
  automation's wait. None of it is written to the chat file, and chat's
  limits, keeping times, mute, erasing, a full disk's refusal and rights do
  not touch them: an alarm is never refused, muted or erased because of
  chat.
- The row is always first; it is not muted, left or removed, and nobody else
  is in it. Its alerts follow a notification's importance. A notification with
  buttons not yet answered is shown above the rest until it is answered,
  dismissed, or its automation stopped waiting (the answer somebody else gave
  closes it for everyone it went to, [rules](rules.md#then-steps)), and the
  row and Chat's badge count them; notifications from the same automation with
  the same words, one after another, are drawn as one, with how many and the
  last time. The row has no writing field. The Chat card and a wall panel
  never show it; tapping one of the phone's notifications opens it.
- With chat off, and for a person whose chat is `none`, the Notifications
  page is as it was.

**Search** (`GET /chat/search?q=`, `ChatSearch`): the conversations the asker
is in, a word or the start of one, matched after one fold (lower case,
accents taken off, runs of spaces as one), newest first, 50 results a page
(`before`: the place of the last one, with `conversation`), with the
writers of its results each once (`people`), by their names as they are
now, and one who is no longer here under the name their messages stay
under (`gone`). It reads the
asker's conversations directly and stops at 20,000 messages, 8 MB of text or
50 ms of processor time, whichever comes first, and says how far back it
looked (`reached`). One search runs at a time in the installation
(`429 limit_reached`, `limit` `chat_search`, with `retry_after_s`). A page
goes on only from a conversation the asker is in (`404 not_member`
otherwise, whether it exists or not) and from a place they may read: a
place before their start there is answered as a message from before it is
(`404 not_found`), and nothing of either is read.

**Saving** (`GET /chat/conversations/{cv}/export`, `GET /chat/export`): a
member saves a conversation they are in, or all of theirs at once, as one ZIP
file (`application/zip`, `Content-Disposition: attachment`,
`Cache-Control: private, no-store`): for each conversation its messages with
writers, times and replies, once as JSON and once as text to read, and a
folder of its pictures. It is made as a stream, one at a time in the
installation (`429 limit_reached`, `limit` `chat_export`, with
`retry_after_s`), and works while chat is off; a conversation the asker is
not in answers `404 not_member`, and a home that keeps no chat file saves a
ZIP with nothing in it. It is never done at a wall panel: either route with
`?panel=`, with the panel's id or without, is answered `403 forbidden`, as a
read mark sent so is.

- **What it holds:** a folder for each conversation, named as the asker
  reads its name (Family's in their language, a direct one's by the other
  person, one removed from the home by the name the chat file keeps), with
  a `_` before a name Windows keeps for a device (`CON`, `PRN`, `AUX`,
  `NUL`, `COM1` to `COM9`, `LPT1` to `LPT9`, in any letter case, with or
  without an extension), in the overview's order. In it `messages.json`,
  in the shape of a `ChatMessages` without its limits of an answer, with
  every message from the asker's start, each as the asker is answered it,
  and its writers no longer here (`gone`);
  `messages.txt`, each message as `2026-11-24 18:05 Amy: words`, the time
  in the home's time zone, a reply with `(↩ Bob: its first line)` (nothing
  for a reply to a removed message), a
  picture as `[pictures/cp_….jpg]`, lines after the first indented, the
  conversation's own lines, removed messages and those the asker removed for
  themselves left out; and `pictures/`, each picture the asker may see as
  `<id>.jpg`, `.png` or `.webp`. A camera's still the asker may not see is
  not in it, its message says so (`hidden`), and no camera is named.
- **How it is made:** each entry stored as it is, its size and checksum
  after its bytes (ZIP's data descriptor), at most 10,000 files; the messages
  read in steps of at most 50 and 256 KiB, each on a reading connection of
  its own; sent in pieces of 64 KiB, two waiting at most beside the up to
  408 KiB the HTTP server holds ahead of a slow reader. A saving that ends
  before its file is whole, because a read failed or the page took nothing
  for 60 seconds, ends the download as failed rather than as a file that
  seems whole.

**Erasing.**

- **One's own messages:** one by one with `DELETE .../messages/{m}`, or all
  at once with `DELETE /chat/mine` (`202`, an operation `chat_erase_mine`, done in
  steps of at most 500 messages with the writer free in between); a person's messages written at a
  wall panel on their sign-in are theirs. It takes everything of theirs that
  its walk through the conversations finds until it ends, messages written
  while it runs included. The home's messages that hold
  their words go with them. Each erased message leaves the mark a removed
  one leaves, with its own number (`removed.erased`), so every client that
  catches up drops the words, and the alerts it gave are settled
  (`chat_clear`). The operation says how far it came (`progress`) on the
  topic `operations`, to the person; asked again while it runs, it is
  answered as it is; a restart takes it up again where it stopped, as the
  same operation. It works while chat is off, whatever the person's chat is
  now, and with no chat file it is done at once.
- **Removing a person** (`DELETE /people/{id}`) is out of every conversation
  at once; `chat_messages` chooses whether their messages stay under their
  name (`stay`, when left out) or go (`go`), as erasing their own does: an
  operation `chat_erase_mine` of theirs, with the home's messages that hold
  their words. In a household that is every home's chat, since they leave
  the installation; in a building the flat's whose membership ends. Their
  pictures uploaded and not yet used go with them. The chat file keeps the
  name and colour they had (at most 1,000 people no longer here, the one
  kept longest ago let go), and a page names them so in `gone`; a person of
  the home without a sign-in is `gone` there too, under their name. The
  name, and with `go` the erase as under way, are written into the chat file
  before the person is removed, so that a stop in between leaves the erase
  to go on at the next start. A removal leaves the person no time to save
  theirs, and the page that removes says so.
- **The home's chat:** `POST /chat/erase`, by an administrator of the home,
  erases all of it without reading it, 7 days later (`ChatErase.at`); one
  already coming is answered as it is, and a home that keeps no chat file
  has nothing to erase (`409 conflict`). Every member (each person in one of
  its conversations) is told at once by a notification of the core's own,
  in their language, and can save theirs until then; `DELETE /chat/erase`
  takes it back, and they are told so (`{}` either way); `GET` says whether
  one is coming, to anyone of the home. All three work while chat is off.
  On its day it deletes the chat file and pictures, and does not change the
  switch: with chat on, the home starts anew at once, with a new file and a
  new epoch, Family and its first line, and every topic of chat on the
  home's connections is told to load again (`reload`), finding the new
  epoch, or that a conversation is no more (`not_member`); with chat off,
  nothing is left, and no timer of chat's. The activity log names who asked
  and who took it back.

**Keeping.**

- **Times:** messages 365 days, pictures from people 90 days, pictures from
  automations 30 days, each set otherwise by an administrator of the home
  (`ChatSettings.keep`, 1 to 365 days; in a building no flat's above the
  installation's longest, 365 days). A shorter time takes away what was
  written before the change only 7 days later (`keep_from`), and until then
  the longer of each time before and each time set holds: every member is
  told by a notification of the core's own, can save theirs until then, and
  the activity log names who changed it.
- **The night** runs once a night, at 03:00 in the home's time zone, on
  chat's one timer; a night missed while the core was stopped runs when it
  starts. With chat off it runs on the kept file while that holds a message
  or a picture. It works in steps of at most 500 messages with the writer
  free in between, and goes by place (`expired_before`): the keeping times
  of messages and pictures (a picture the keeping time took answers `410`,
  and its message says so as a change with its own number); the limits;
  the keys against a retry older than 8 days; uploads left unused past
  their 10 minutes and pictures' files that a crash left with no message.
  The keeping times do not run on a night when the hub's clock moved by
  more than a day since the night before (by the core's own clock while it
  ran since, else a clock earlier than that night), or was never set; it
  then writes an activity entry instead, and the next night is judged
  against this one.
- **A pin's end** takes it down at that moment, on the same timer.
- **Limits of a home:** 100,000 messages and 64 MiB of them (its chat
  file's used pages), 200 MiB of pictures; of a flat: 10,000 messages and
  6 MiB, 3 MiB of pictures. Beyond its own limit a home's oldest go first,
  pictures by their time and messages by their time across its
  conversations, but never a conversation's newest 200 messages or its
  newest 64 KiB of them, whichever is less. All chat of an installation
  takes at most a tenth of the data disk's size and at most 1 GiB, counted
  as the files' used pages and the pictures' bytes. Only that cap refuses:
  new pictures first (one that would pass it), then messages (once it is
  passed; `507 storage_low`); the home's administrators get one
  notification, and another only after chat had room again.
- **Kept** in one folder for each home that has chat on, `chat/<home>/`,
  with the file `chat.db` and its pictures in it, never in `home.db`, which
  holds only the
  home's chat settings (a row once chat was turned on, and always one
  beside a chat file: a file a restore or a stop left without its row gets
  the usual settings back at the next start, and before its home is removed
  or moved away, so that it expires and can be erased), `Rights.chat` where
  an administrator changed it, and a person's own chat settings (a row once
  they changed one). No message's text is held in memory. A message
  acknowledged to its writer survives a power cut. Pages of history, saved
  files and searches are read on a connection that only reads: at most 2
  such answers at once in the installation, the others wait.
- **Backups:** in a household the chat files and pictures are in every
  backup, each file copied by SQLite with its pictures as they are at that
  moment, a picture still being written left out, their bytes counted in
  the backup's (`Backup.bytes`). Since each holds all of chat, at most 10
  backups are kept, and those beyond the newest take together at most
  chat's own cap, a tenth of the data disk and 1 GiB: the oldest go first,
  and the newest always stays, the one an update makes among them. In a
  building a flat's chat is never in the installation's backup and is
  never restored by the building's administrators.
- **Restoring** leaves the chat files that exist as they are, and a home's
  chat settings go with its chat file: where a restore of the whole
  installation keeps a home's file, the home keeps the chat settings it has
  (an erase asked or taken back, the keeping times, on or off), not the
  backup's. It brings chat back from the backup only where there is none (a
  new machine), or where the home's chat was erased first, and the backup's
  chat settings with it; messages removed since the backup come back with
  it, and the page says so. A restored file has a new epoch, and
  its members are told: every chat topic of the home loads again, and a
  page that holds the old epoch's numbers is answered `reset`. Where a chat
  file is kept beside a restored home, the core, on opening it, takes out
  the members who are not people or groups of the restored home (a group's
  people with their lines, the group itself without one), and those the
  restored rights forbid, each with the conversation's line. The chat of a
  home that the restored installation does not have is set aside with what
  was there (`before-restore-<time>/chat/`), so that no home made later
  under the same id finds it.
- **Moving:** a home's package holds no chat ([below](#moving-a-home)); a
  home is neither moved away nor removed (`DELETE /installation/homes/{id}`)
  while it keeps a chat file: both are refused (`409 conflict`, the removal
  with the field `/chat`) until its chat is erased, with its 7 days; the end
  of a move away takes the home's chat with it. From the removal's step that
  would take its chat to the removal's end, for `DELETE` and at the end of a
  move away alike, the home is marked as being removed, and turning its
  chat on meanwhile is refused (`409 conflict`).
  A flat's move-out deletes its chat file, pictures and settings as a
  fixed step ([below](#moving-in-and-moving-out)).

**Live** ([below](#the-event-connection)): the topic `chats` sends the
asker's conversations (`ChatOverview`: each `ChatSummary` with its name, the
faces of at most 4 members (in a direct conversation whose other person was
removed from the home, that person, `gone`, as its `people` name them: by
the name the chat file keeps, or in a building, while they are a member of
another flat, by their name now; one out of it while of the home still,
`out`, by their name now), its last message's first line cut to 100
characters, none while it holds only its own lines, unread, mentions, its
alert setting, its newest number, and whether the home is in it, with what
it hears and whether words may be passed on, `home`, `home_hears` and
`pass_on`), then
one `ChatSummary` whenever one changes (a message, its header, the asker's
read mark or their own alerts and mute), and `{id, removed}` for one the
asker is out of; `chat_count` sends two numbers for the menu's badge
(`ChatCount`: conversations with unread, and mentions), to which the page
adds what waits in the row Home; `chat:<cv>` sends the conversation's header
and its newest messages, up to 50 and 64 KiB (`ChatMessages`), then each
change with its number (`ChatChange`). A change that a member may not see (a
message from before their start, another person's "Remove for me") reaches
them as its bare number, so every member gets every number. A client holds
`chat:<cv>` only for the conversations open on the screen or on a Chat
card; it follows the others through `chats`, whose summaries carry each
one's newest number, and catches up with `since` when one is opened. After
a `reload`, or on a new connection, it subscribes to each open one with
`since`.

**Pace.** A person: 30 messages a minute and 1,000 a day; 10 new
conversations a day. An installation: 120 messages a minute and 20,000 a day,
from people and automations together. Beyond that, `429 limit_reached`
(`limit` `chat_pace`, with `retry_after_s`). What a page sends after a lost
connection goes at this pace and is not refused for it. Pace is counted in
memory only, nothing is held once a count's time has passed, and nothing
while chat is off. Automations have their own ([rules](rules.md)).

**Who may do what**, of what the asker's `Rights.chat` allows:

| What | A member | Who runs it | An administrator of the home | Anyone else |
|---|---|---|---|---|
| Read, write, react, pin, answer a button, set their alerts | yes | yes | only where a member | no (`not_member`) |
| Edit a message | their own | their own | their own | no |
| Remove a person's message | their own | any, in Family and a group | their own | no |
| Remove a message of the home for everyone | the one that holds their words | as a member | where a member | no |
| Name it, what the home hears, passing on | no | yes | where they run it | no |
| Add and take out members | no | yes, a group only if they may see it | where they run it | no |
| Leave | a group | a group | a group | no |
| Turn chat on and off, keeping times, erase the home's chat | no | no | yes | no |
| Save, erase their own | yes | yes | yes | no |

**Limits:** 200 conversations in a home, 50 in a flat (`limit_reached`,
`limit` `chat_conversations`); 100 members in a group conversation
(`chat_members`); a message of 4,000 characters, 50 parts, 16 KiB as stored,
20 mentions and 5 links to the home's own things; a group conversation's name of 40 characters; 12 different
reactions on a message, an emoji of 32 characters; 5 pins in a conversation;
3 buttons with labels of 30 characters; a picture from a person of 512 KiB
and 1,600 px, its small form 16 KiB, one for a message; a camera's still of
2 MiB; 2 uploads at once in the installation, 5 unused for a person, each for
10 minutes; 100,000 messages and 64 MiB in a home, 10,000 and 6 MiB in a flat,
a conversation's newest 200 or 64 KiB kept; 200 MiB of pictures in a home,
3 MiB in a flat; all chat at most a tenth of the disk and 1 GiB; kept 365,
90 and 30 days; a page of 50, at most 100; a conversation's first answer 50
messages and 64 KiB, "what changed" 500 and 256 KiB; an answer or a frame of
256 KiB; 2 answers read from the disk at once, one search and one saved file
at a time; 64 KiB of messages stored in one step; a writing mark once in 3 s
from a person, shown 6 s, none above 20 members; a read mark written at the
core's minute, all that wait in one step; seen faces in conversations of at
most 20 members; a person's 30 messages a minute, 1,000 a day and 10 new
conversations a day; an installation's 120 messages a minute and 20,000 a
day; a retry's key checked
for 8 days, or the home's keeping time of messages when shorter; a page's
queue of 100 messages for 7 days; search of 20,000
messages, 8 MB or 50 ms, 50 results a page; erasing a home's chat and a
shorter keeping time after 7 days; a message written at a wall panel changed
there for 5 minutes. A counted limit answers `limit_reached` with its name
(`limit`): `chat_conversations`, `chat_members`, `chat_reactions`,
`chat_pins`, `chat_uploads`, `chat_pace`, `chat_search` and
`chat_export`. A message's own size (its characters, parts, bytes as
stored and mentions) is refused as `invalid` with its field, and a picture
too large as `413 too_large`.

## Where a new device goes

A home need not have rooms. Its own place, the home (`p_home` for the first
home), holds what is in no particular room: in a flat of one room, all of
it; in any home, the services, such as the weather. A device whose `place`
is the home is **in the whole home**: on the home screen in a section of its
own, in the home's place commands and status, in the whole home's quiet
hours, and given to whoever is given the whole home.

A device that first appears goes, in this order:

1. **To the room its module suggests** (`suggested_room`), when the home has
   a room of that name.
2. **To the whole home** when it is a service, not a thing in the home
   (`service`, as its module says: a forecast, an AI model, a message
   channel), or when the home has **no rooms yet**: nobody is asked for a
   room the home does not have.
3. **Nowhere yet** otherwise: without a `place`, it waits among the new
   devices, with the room its module suggests, until a person puts it
   somewhere.

A phone waits to be someone's, and a device shown from another home has no
room here: neither takes a place. A device **in no room** (without a place,
or in the whole home) keeps its `suggested_room`; a room made later with
that name takes it, so devices of a home without rooms go to their rooms as
the rooms are named.

## A device built into another

A module may describe a component as a device of its own when it has a
firmware or an availability of its own, such as each radio chip of a
gateway; it names the device it is built into (`part_of` in the [module
protocol](module-protocol.md#devices-parts-capabilities)). The core answers
it with `part_of`, that device's id, and keeps it in that device's home and
place: when the device is put in a room or moves to another home, its
components go with it, and a room given to a component itself is replaced
by its device's. A device that has no place yet first takes the place a
person gave one of its components, so that the room chosen is kept.

The web UI shows a component as a part of its device:

- **Not on its own:** the new devices, the rooms, the list of devices and the
  home screen leave it out; the device's page lists its components with
  their state and links to each one's page.
- **Its own page** names the device it is in and offers no room; its
  firmware updates and what it does are its own.
- **Counted once:** the home's count of devices leaves components out
  (`devices` of [a home's summary](#homes-of-this-installation)); one that
  does not answer is counted in `not_answering` only while its device
  answers.

## Reconnecting a device

A device that does not answer is brought back without being set up again.
`POST /devices/{id}/reconnect` starts its module's conversation for it, the
one with the purpose `reconnect` ([module
protocol](module-protocol.md#reconnecting-a-device)), and answers its first
step; the conversation goes on with `POST /setup/{flow_id}/step` and on the
event connection, as any set-up conversation does. It is the same for every
kind of device: the module decides what to do (open its Zigbee network for
the device, search the home network for its hardware address, listen for it
over Bluetooth).

- **Rights:** `configure` for the device, for the request and every step of
  its conversation.
- **Which conversation:** the module's conversation with the purpose
  `reconnect` whose `networks` hold the device's network, or that names no
  networks. Without one, or when the module refuses the device, the answer
  is `422 unsupported_command`, and the UI shows a checklist instead. A
  device of the core's own (a helper, a list, this machine) or of another
  home is `422 invalid`; a module that does not run is `503
  module_unavailable`.
- **What the device says of it** (`Device.reconnect`, as its module says):
  `needed` while the module holds the device back, sending nothing with its
  sign-in, until a person has been through the conversation (something
  about how it is reached changed): the UI titles it "Waiting for you" and
  offers Reconnect, with no checklist. `none` when the conversation does
  not apply to it (it has no address of its own to look for): the UI shows
  the checklist and no Reconnect. Left out: the conversation applies as
  for any device that does not answer.
- **The device stays what it is:** its id, name, room, kind, rights, its
  place on every screen, its rules and its history. Its module finds the
  same hardware again, with the same id within the module.
- **The end** is the conversation's `done` step, whose `device` names the
  device that answered by its id within the module (`Device.module_device`).
  This device's: it is back, and the activity log has an entry
  `reconnected` with the person as its cause. Another device's: a different
  one joined instead (a new device of the same module), which
  `POST /devices/{id}/replace` can put in this one's place
  ([below](#replacing-a-device)); the UI offers it with both chosen.
  Without `device`: it did not come back.
- **Limits:** the module's, for its conversations; one wait of at most 4
  minutes at a time, the next opened by the person.

## Replacing a device

A relay used by rules, scenes and cards breaks; the person pairs a new one
and puts it in the old one's place, and everything keeps working with
nothing edited. The old device (its id, `d_…`) stays what the home names;
it is linked to the new hardware.

- **The check**, `GET /devices/{old}/replace/check?with=<new>`, lists every
  use of the old device and its parts, with where it is (`ReplaceCheck`):
  rules (triggers, conditions, steps; a rule made from a recipe is a rule),
  routines and scenes; the cards and tiles of the home's arrangement and of
  every person's; helpers worked out from it or commanding it (groups,
  sums, formulas and the rest); rights people have on it; tokens and
  connections for AI assistants with rights on it; people's notification
  channels. A part named as one of a kind in a place ("every lamp in the
  Hall") is a use too (`group`). For each use it says what the use needs
  (a part, a capability, a value, a command, an event) and whether the new
  device, by the mapping of parts, has it (`covered`), or what it lacks
  (`lacks`). Uses of the home screen's own (a room's average, a group card)
  follow the room and are not listed.
- **The mapping of parts** says which new part takes the place of each old
  part. The core proposes one (`proposed`): the new part with the same id,
  else the first new part left with the same capabilities, else the one
  left with the most capabilities in common; the person may change it
  (`parts`, `main:switch_0,socket_2:`, nothing after the colon for an old
  part with no successor). A new part that takes no old part's place is
  added with its own id (with `_2`, `_3` … when an old part has it).
- **Warnings**, which do not stop it: the two are of different kinds (the
  old device keeps its kind, and its parts theirs), or of different modules
  (a Zigbee relay replaced by a Shelly relay; nothing the old module kept is
  carried over), the new device was added more than a day ago (its own
  history is no longer shown), an old part has no successor.
- **The new device must be unused.** It was just added, and its id
  disappears. A rule, a card, a right or anything else naming it is listed
  in `in_use`, and the replacement is refused with `409 in_use` until it is
  changed.
- **The replacement**, `POST /devices/{old}/replace` with `{"with": <new>,
  "parts": {<old part>: <new part>, …}}` (the proposal when `parts` is left
  out), needs `configure` for both devices. In one transaction the old id
  takes the new hardware: its module, its id within its module, what the
  module says of it (identifiers, maker, model, versions), and its parts
  renamed to the old part ids, so rules, scenes and screens name what they
  named. The device keeps its name, room, kind and its parts' kinds (a
  part's new kind is kept as the person's), its parts' names, hidden,
  rights and its place in every arrangement; the new device's id is gone.
  Its live values are the new device's from that moment. It refuses a
  device of the core's own (a helper, a list, this machine), the same
  device twice and a mapping that names a part either device lacks or a
  new part twice (`422`).
- **History and statistics continue** under the old values: a value is
  named by the device, the part, the capability and the value, and they
  stay the same. `Device.replacements` lists the replacements, newest
  first, at most 20, each with when and the hardware before and after
  (`Hardware`: module, its id there, maker, model, model code); charts
  mark the day ("Replaced on 8 Nov: TRETAKT smart plug → Shelly Plus 1").
  The activity log has an entry `replaced` with both.
- **The modules.** The answer says what followed (`Replaced`). When both are
  of one module that offers `replace`, it is told first
  (`device.replaced`, [module protocol](module-protocol.md#a-device-replaced-by-another))
  so that it carries over what it keeps for the old one, such as Zigbee
  groups and bindings (`carried_over`). Then the old device's module, if it
  runs, is asked to remove the old hardware (`device.remove`); a broken
  device, a module that no longer knows it, one that is off or refuses is
  said (`removal`), and the replacement stands. Old hardware that its
  module still lists is not added to the home again as a device of its
  own, until it joins its network again (`Device.joined_at` after the
  replacement) or the module removes it.
- **Undo.** It is in the record of changes as `device.replaced` (subject
  the old device, versions of its hardware), offered as "Undo" right after
  it, and undone like any change: the old device is linked to its hardware
  before, with its parts and live values as they were, and the new device
  comes back with its own id, name and room. An old device its module
  removed in the meantime is linked again when it joins again. The undo
  needs `configure` for the old device; undoing the undo replaces it again.

## Firmware updates

A device whose module can update its firmware has `Device.firmware`
([module protocol](module-protocol.md#firmware-updates)): what is installed
(`installed`, else `versions.software`), the update its module found, when
it last looked, the update that runs (`updating`, with its state and
progress) and how the last one ended since the core started (`last`). The
core keeps what modules report as part of the device; a device without it
is not updated through HomeSM, and a home whose modules update nothing
(`GET /firmware` with no `modules`) shows nothing of updates.

- **Looking:** `POST /devices/{id}/firmware/check` asks the device's module
  about one device, `POST /firmware/check` every module that updates
  firmware about all of theirs; each answers `202` with an operation of the
  kind `firmware_check`, which ends when the modules have looked (its
  progress is the share of them that did). What they found arrives as the
  devices' `firmware` on the topic `devices`. A check of every device in
  progress answers a second request, for a device of its modules or for all,
  with itself.
- **Once a day** the core asks every running module that updates firmware
  about all its devices: 24 hours after they were last all asked, whoever
  asked, or a minute after its start when that has passed (`next_check`). It
  waits for that instant and does not poll; a module also reports updates it learns
  of by itself.
  Updates are never installed by themselves: a person chooses each one.
- **Installing:** `POST /devices/{id}/firmware/update` with the `version`
  the person saw, which must be the version of `firmware.update` (`409
  conflict` otherwise: the offer changed). It answers `202` with an
  operation of the kind `firmware_update`; its progress reaches everyone who
  sees the device as `firmware.updating` on the topic `devices`, the person
  who started it also as the operation, and it ends `done`, `failed`,
  `cancelled` or `unknown` in `firmware.last`.
- **Rights:** looking at or updating one device needs `configure` for it;
  looking for every device needs `configure` for the home. A device of a
  protected kind (the device's or any of its parts': a lock, an alarm, a
  garage door) needs the right for protected kinds as well to be updated.
  `GET /firmware` lists only the devices the asker may see.
- **One at a time:** one update per device. A device that cannot be reached
  is not updated (`503 device_unavailable`), except one that sleeps and
  updates when it wakes (`update.sleepy`).
- **Stopping:** `POST /operations/{id}/cancel` asks the module to stop it.
  An update the device is installing already cannot be stopped: the answer
  is `409 conflict` and the update goes on.
- **History:** the end of every update through HomeSM is an activity entry
  `firmware` of the device (`data.state` `done`, `failed`, `cancelled` or
  `unknown`, with the version before and the one to install), and so is a
  change of the installed firmware made outside HomeSM (`data.state`
  `changed`: an update from the maker's app), with the cause, so the
  device's page shows when it got which version.
- **Restarts:** an update outlives a restart of the core: the module still
  reports it, and the core takes its operation up again. When the module
  restarts and drops it, the core ends it, `done` when the device has the
  new version and `unknown` otherwise. An update that has not ended after 24
  hours ends `unknown`, and the module is asked to stop it.

| Limit | Value |
|---|---|
| Updates in progress | one per device; 32 in the home (`429 limit_reached`) |
| Checks in progress | 8 (`429 limit_reached`); a check that has not ended after 10 minutes ends `unknown` |
| An update | 24 hours, then it ends `unknown` |
| How the last update ended | one per device, kept in memory since the core started |
| Progress passed on | when its whole per cent or its state changes |

### Firmware too old

A device whose firmware is older than its module works with carries
`Device.firmware_required` ([module protocol](module-protocol.md#firmware-too-old)):
the version the module needs (`version`), the one the device runs
(`installed`, when the module could read it) and the maker's instructions
for updating it (`help_url`). The device stays in the home with its id,
name, room, rules, cards and history, and is not used until it runs a
firmware its module works with:

- **Its state for people** is "Firmware too old", in place of its values,
  on its page, its tiles and in lists, as "Left the network" is for a device
  that left; its values are `unavailable`.
- **Its commands** are `409 firmware_too_old`, and nothing is sent. A rule's
  step that commands it fails with that reason, and a command to every part
  of a kind in a place leaves it out.
- **`GET /firmware`** lists the devices the asker may see that are too old
  (`too_old`), so the firmware page shows them beside the updates.
- **A set-up step** may carry the same object: an entry of a `choice` (a
  device found that is too old, shown and not chosen) or an `error` step
  (the device the person typed in or chose). The core passes it on as the
  module sends it.
- **It ends** when the module reports the device without it: its firmware
  is new enough, and its values come back as the module reads them.

The words are the UI's, put together from these fields, never a module's
(`t()` keys, `ui/src/text/en.ts`). Each key is a whole sentence, joined in
this order: what HomeSM needs, what the device runs, what to do.

| Key | English | Used |
|---|---|---|
| `firmware.too_old` | Firmware too old | the device's state; the mark on a choice's entry |
| `firmware.needs` | HomeSM works with this device from firmware {version} on. | a choice's entry, the device's page |
| `firmware.needs_named` | HomeSM works with {device} from firmware {version} on. | an `error` step with `name` or `model`: "name (model)", or the one it has |
| `firmware.yours_runs` | Your device runs {installed}. | adding, with `installed` |
| `firmware.yours_older` | Your device runs an older one. | adding, without `installed` |
| `firmware.then_add` | Update its firmware, then add it again. | adding |
| `firmware.it_runs` | It runs {installed}. | the device's page, with `installed` |
| `firmware.it_older` | It runs an older one. | the device's page, without `installed` |
| `firmware.not_used` | HomeSM does not use it until its firmware is updated. | the device's page |
| `firmware.how_to_update` | How to update it | the link to `help_url`, the maker's page |
| `firmware.update_here` | Update it here | the device's page, when its module offers an update (`firmware.update`): opens it |
| `error.firmware_too_old` | This device's firmware is too old for HomeSM. Update it first. | a command refused |

So a device found in a search reads "HomeSM works with this device from
firmware v3.4.5 on. Your device runs v2.7.6. Update its firmware, then add
it again.", with "How to update it" beneath, and its entry cannot be chosen.

## Updates of HomeSM itself

HomeSM looks after its own updates (architecture, A66, A78, A79). The core
reads the file of its channel
([update files](update-files.md#the-channel-document)), tells an
administrator of the installation what it offers, and installs nothing until
one of them presses Update. Every call here is for an administrator of the
installation (`403 forbidden` otherwise), and `Update` is what each of them
answers.

| Call | What it does |
|---|---|
| `GET /system/update` | what the core holds now; it fetches nothing |
| `POST /system/update/check` | reads the channel's file now, at most once a minute; answers at once while a look or an install is in progress |
| `PATCH /system/update` | the settings, one or both: `channel` (`stable`, `beta`, `dev`), and `automatic`, whether the core looks by itself |
| `POST /system/update/install` | an administrator's confirmation: installs the `version` and `build` named, which must be those of `available` |

- **What is installed.** `installed` is the version and the commit of the
  program that answers. `installed_as` is how it was installed: `archive`,
  `image`, `smhub_package`, `windows`, `android_app`, or `unknown` for a
  developer's build ([running HomeSM](../running.md#updates-of-homesm)). It
  stays the same after an update. `installs_itself` says whether
  `POST /system/update/install` installs an update here: everywhere but in
  the Android app, which a person updates by `available.download`, in a
  developer's build and in a demo (`409 conflict` there).
- **Looking.** The core reads `<updates>/<channel>.json` 24 hours after it
  last looked, whoever asked for that look and whatever it found, or a minute
  after its start when that has passed (`next_check`), and when an
  administrator asks (`POST /system/update/check`, which the UI sends when
  Settings › Updates opens). It waits for the instant and does not poll, and
  the time of the last look (`checked`) outlives a restart. When a person
  asks, a channel's file is read at most once a minute: a call sooner answers
  what the last look found. While a look or an install is in progress the
  call does not wait for it: it answers the update as it is, with `install`
  when one runs. `<updates>` is the address given with `--updates`
  ([options of the core](../running.md#options-of-the-core)).
- **Not by itself.** `automatic` is true until an administrator turns it off
  (`PATCH /system/update`). Then the core reads the file only when it is
  asked: by `POST /system/update/check`, which the UI sends no more when the
  page is opened, for another channel, and for an install. `next_check` is
  left out, and a look in progress ends where it stands. What an earlier look
  offered stays. Turned on again, the core looks at once when its last look
  is a day old.
- **What is offered.** The file is held against
  [the checks a reader makes](update-files.md#what-a-reader-checks): the
  kind `channel`, the channel asked for, every field, and that the release's
  files lie in HomeSM's one repository. Its
  release is `available` only when it is newer than what runs, by
  [the rule of the channel files](update-files.md#which-release-is-newer). The
  version that runs is compared with its own `made`: the one of the channel
  document it was installed from, or the time it was built. `available`
  carries the version, the build, when it reached the channel, the address
  of its notes, which the browser opens and the core never fetches, what is
  new in a few lines (`changes`, when the file has them), the size of the
  file for this machine (`bytes`) and about how many minutes the update takes
  (`minutes`: two megabytes a second to fetch it and as many to unpack it,
  and one minute for the backup and the restart, rounded up); a release with
  no file for this machine has neither and cannot be installed here. For the
  Android app `download` is the address of the new app. The
  accepted file is kept in the data folder and read again, with every
  check, when HomeSM starts, so an offer outlives a restart without a
  request.
- **Why nothing can be offered** is `problem`, left out after a look that
  read and accepted the file:

  | `code` | Meaning |
  |---|---|
  | `off` | HomeSM was started with an empty address for its updates (`--updates ""`): it never looks, and offers nothing |
  | `demo` | a demo reaches no service |
  | `unreachable` | the file could not be read: no network, no such file, an answer that is not the file. What an earlier look offered stays |
  | `refused` | the file was read and refused; `word` is the word of the check that failed (`kind`, `channel`, `address`, …), and nothing is offered |

- **The channel** is `stable` until an administrator changes it
  (`PATCH /system/update`). What the old channel offered is forgotten, and the
  new channel is read at once, unless its file was read within the last
  minute: then what that look found stands, and `checked` says when it was, so
  changing the channel there and back fetches nothing more.
- **Installing** (`POST /system/update/install`, `202`). Nothing is
  downloaded before it. The steps arrive as `install.state` on the topic
  `update`:

  | `state` | What happens |
  |---|---|
  | `downloading` | the channel's file is read again, and must still offer the build; the file for this machine is fetched from the address the channel document names, never more bytes than the document states, with `bytes_done` of `bytes_total`; its SHA-512 and its length must be the document's |
  | `unpacking` | the archive is unpacked into the data folder, beside the version that runs; the new program is started once to say its version, which must be the release's |
  | `backing_up` | a backup of the home is made, as `POST /system/backups` makes one |
  | `restarting` | HomeSM starts again, as the new version |

  An install that stops before `restarting` changed nothing: `last` has the
  outcome `failed` and the `reason`. One install runs at a time (`409
  conflict`).
- **The end** is `last`, kept until the next install ends or a person takes
  the installed version away: `installed`, the new version runs; or `failed`
  with the `reason`, and the version before runs. `not_started` is the one
  failure after the restart: the machine could not start the new version's
  program at all, so the version before runs again and the new one was
  deleted. Nothing else goes back by itself
  ([going back by hand](../running.md#go-back-to-the-version-before)).
- **Pushed.** Every change of `Update` reaches the topic `update`, whose
  state is the same object: a look, an offer, each step of an install with
  its progress (at most once a second while downloading), the end.
- **In a demo** `GET /system/update` answers with `problem.code` `demo`;
  nothing is ever fetched, and the other calls are refused as every change
  is ([a demo](#a-demo)).

## A floor's plan

A floor, or a home without floors, drawn from above (`FloorPlan`,
`/places/{id}/plan`): its rooms' shapes, its walls with doors and windows
in them, and where its devices are. The page draws it and uses it; the core
keeps it as it was sent, one document per floor in `home.db`, so that every
browser and every backup has the same plan.

- **Lengths** are centimetres, x to the right and y downwards, from an
  origin of the page's choosing; every point within a kilometre of it.
- **Rooms** are named by their place, one shape each, of 3 to 200 corners.
  **Walls** have 2 to 200 corners and a thickness of 1 to 100 cm (the page
  offers 10 cm inside and 25 cm outside). **Doors and windows** sit on a
  segment of a wall of the same plan (`seg`, from corner `seg` to the next),
  their middle `at` along it from 0 to 1, 10 to 1000 cm wide; a door's
  `flip` hinges it at the other end (1), swings it to the other side (2) or
  both (3), and `style` says how it opens: `swing` (left out), `sliding`,
  `roller`, or `passage` for an opening with no door. A window may be covered (`cover`) by a roller shutter outside
  or curtains inside. A door or a window may follow devices, each with its
  part when it has several: its contact sensor (`device`) draws it open or
  closed, what moves it (`motor`: a roller door's motor, a window's shutter
  or curtain motor) how far it is open, and a door's lock (`lock`) locked,
  unlocked or jammed; without one, a door is drawn open and a window closed. **Rooms
  and walls** round each corner by its `round` (centimetres, one for each
  corner). **Furniture** (a kitchen, a sink, a toilet, a bathtub, a shower,
  a bed, a wardrobe, a bedside cabinet, a table, a chair, a sofa, a TV, a
  laptop, a heater, a plant, a lamp, a car, a printer, a network hub (a
  switch, a router, an SMHUB), a mailbox, a bicycle, a motorbike) has its middle, its width and
  depth (5 to 2000 cm) and how far it is turned; a skylight may follow its
  contact sensor or blind motor (`device`). **Labels** are texts of 1 to 80
  characters, with their height and turn; **hatched areas** (`voids`) are
  shapes nobody walks on, a stairwell or a shaft; `north` says which way is
  north (degrees clockwise from up), for the sunlight. **Devices** are on a plan
  once, at a point; a light's `glow` (0 to 2000 cm) is how far its colour
  lights the floor around it while it is on, and `facing` which way a
  sensor that follows people (`target_position`) looks, in degrees
  clockwise from up: the page draws its field and the people it follows
  from it ([capabilities](capabilities.md#peoples-positions)).
- **Limits:** 100 rooms, 500 walls, 500 doors and windows, 500 devices, 500
  pieces of furniture, 200 labels, 100 hatched areas, 256
  KiB as JSON (`too_large` above). Anything else, or a wall, segment or id
  that does not fit, is `invalid` with the field.
- **Names, not copies:** a plan is not changed when a room moves to another
  floor or a device is removed; the page leaves them out and drops them the
  next time it saves.
- **Who:** people who may see the floor read its plan (an empty one until
  it is drawn); people who may configure it save and remove it. A room or a
  zone has no plan (`invalid`).
- **Open pages follow** the topic `places`, sent when a plan is saved or
  removed. Removing a floor removes its plan. A plan's changes are not in
  the record of changes: its editor has its own undo.

## The home screen

The screen a person sees is made of **layers**, merged in their browser:
the generated screen (the home's floors and rooms, each place's devices
with their automatic cards), then the home's layer, then the layer of the
one group whose screen they follow, then the person's. A wall panel
HomeSM knows ([below](#wall-panels)) shows the generated screen, the home's
layer and the panel's. A layer is a `Screen` document, format 2, that
holds only what it changes over the layers before it: a room nobody
changed keeps arranging itself, and a person who moved one card still gets
the home's and their group's later changes. Each is saved whole with `PUT`
and kept in the record of changes, so a save is undone like any change:

| Whose (`screen.owner`) | Where | Who arranges it | Who reads it |
|---|---|---|---|
| the home's (`home`) | `/system/screen` | administrators | anyone of the home |
| a person's (`person:<id>`) | `/people/{id}/screen` | the person, administrators | the person, administrators |
| a group's (`group:<id>`) | `/people/groups/{id}/screen` | administrators | administrators; its people through their own answer |
| a wall panel's (`panel:<id>`) | `/panels/{id}/screen` | administrators | anyone of the home (the browser that is the panel) |

Reading one answers its layer (an empty one, with `own` false, when it has
none) and the layers below it in order (`layers`, `ScreenLayers`: the
home's first, then for a person the group's), all the browser needs in one
answer. The core checks a layer when it is saved and keeps it as sent; it
never merges layers for a view. It does not check that the devices,
places, routines and scenes a layer names exist: a card whose device is
gone is not shown. A layer is the same document whoever owns it.

- **The group a person follows** (`group` in their answer): the one an
  administrator chose for them in this home (`group_choice`, set with
  `PUT /people/{id}/screen/group`: a group they are in, directly or through
  a group inside it, or `home` for none), else the first of their groups,
  in the home's order of groups, that has a layer; none when none has.
  Group layers are never merged with each other, so what a person sees
  stays predictable. A choice goes when they leave its group, and with the
  group when it is removed, as the group's layers do.
- **A layout per kind of screen** (`screens`): a layer may hold a layout
  of its own for a phone (a browser narrower than 600 px), a wide screen
  or a wall panel, each holding what a layer holds. That kind of screen
  uses it in place of the rest of the layer, every other kind the rest, so
  a layout is the same on every screen until someone gives one kind its
  own. A layout without a `look` has the layer's. A wall panel's own layer is a panel's on whatever screen it is
  edited.

- **What a layer holds:**
  - `favourites`: shown first, in order: devices, each by its card's id
    and shown with its card from its place, and cards of their own, of
    any type and size. They replace the favourites of the layers before
    when present.
  - `status_lines`, `badges` and `badges_when` (when each badge shows):
    each replaces the layers' before when present.
  - `often_used` and `room_cards`: "Often used now" on or off, and the
    rooms as cards or in full (below); each replaces the layers' before
    when present. Left out by every layer, each is off and offered once:
    `false` is a person's "no", which keeps it from being offered again.
  - `look`: how the whole app looks to whoever sees the layer
    ([below](#looks-and-background-pictures)): each of its fields replaces
    the layers' before when present.
  - `background`: the picture behind the home screen, the rooms' pages and
    every page of one's own without one, or `null` for none; it replaces the
    layers' before when present.
  - `rooms`: the floors and rooms it moves, hides and shows again
    (`move`, `hide`, `show`, by place id).
  - `places`: per place (a room, a floor, the whole home) its changes
    there: to its cards, `add`, the cards it adds; `change`, by id, the
    cards of the layers before and the devices' automatic cards as it has
    them, each replaced whole; `move`, `hide` and `show`; and `when` its
    section shows and `status`, what its status line says, each replacing
    the layers' before.
  - `pages`: the pages it adds (a new id, a name, an icon, when it shows,
    a `background` of its own or `null` for none, its cards), and its
    changes to the pages of the layers before (their id with a new name,
    icon, `when` or `background`, and changes to their cards as a
    place's); `page_order`: the pages it moves, hides and shows again.
- **Ids.** A card a layer adds has its own id, `c_` and up to 30 small
  letters and digits, unique in its document and kept while the card
  exists, wherever it is moved. A device's card in its place is named by
  the device's id, or `<device>/<part>` for a device with a card per part;
  the device's id alone names its first card. A room, a floor and a page
  are named by their own ids.
- **A move** (`{ "id": "d_tv", "after": "c_k3m9q2rt" }`) puts what `id`
  names right after what `after` names, or first without `after`. When
  `after` names something that is not there (a device that left, a card
  that was removed), the move is passed over and what it moves stays
  where the layers before put it: its automatic place, when no layer
  moved it.
- **How the browser merges them.** Each list (a place's cards, a page's
  cards, the floors, each floor's rooms, the pages) starts as generated,
  and each layer in turn changes it:
  1. its changes replace the cards with their ids;
  2. what it adds goes at the end, in its order;
  3. its moves are made one after another, each from where the ones
     before left the list;
  4. what it shows again is no longer hidden, and what it hides is hidden.

  Ids of what is not in the list are passed over. Favourites, the status
  lines, the badges and when they show, the background and each field of the
  look are those of the last layer that has them, and a place's `when` and `status` and a page's `when` those of
  the last layer that says. A hidden card, room or page is left out of the
  screen and is there, marked, while arranging; so is one whose condition
  does not hold.
- **The generated screen:** a place's cards are its devices' automatic
  cards in order of their names (a room's own first, then those of the
  places inside it), a device's parts in their order: a forecast for a
  weather or solar forecast, a thermostat for a thermostat, a choice's tile
  wide, else the device's tile. The floors, and each floor's rooms, are in
  the places' order; pages start empty. A device that comes is in its
  place among the rest, however the layers moved the others.
- **A card** (`ScreenCard`) has its id, a type, a size, a name on the
  screen, what it shows (`device` and `part`, or `place`) and the options
  of its type:

| Type | Shows | Options |
|---|---|---|
| `device` | a device's tile, with its controls where they fit | `show`: up to 4 values of any of its parts, in order, the first its main value; `controls` |
| `room` | a room at a glance, from its devices: the average temperature and humidity of its air ([below](#the-air-of-a-place)), the lights on, the windows and doors open | `show`: which of the four |
| `group` | every part of one kind that can be switched, in a place and the places inside it, switched as one | `kind` |
| `graph` | a value with its history, or up to 4 of one quantity | `capability`, `value`, `period`: 6 or 12 hours, a day, 3 days, a week; `more`: up to 3 more values |
| `gauge` | a number within a range | `capability`, `value`, `min`, `max` |
| `forecast` | the weather or a solar forecast, by hours or days | `view`, `count` (1–12) |
| `button` | runs a routine or a scene | `routine` or `scene` |
| `media` | a player: what plays, with its controls | `volume` |
| `thermostat` | the setpoint with − and +, what it measures and does | `modes` |
| `list` | a shopping or to-do list: the items to do | `items` (1–20) |
| `text` | a heading or a note | `text`, `style` |
| `energy` | the power now of a device (`device`, and `part` or all its parts) or, without one, of the home: its home part's, else its grid parts' together, else what every part that measures power says together; on a wide card today's energy and cost, on a large one each of the last 24 hours (`GET /energy`) | none; it names no place |
| `clock` | the time and the date in the person's local format: the home's, or up to 8 places, the first large and the others beside it, each with a label of one's own ("ZH:"), how far ahead or behind the home it is and its day when it is not the home's | `zones` (`home` or a time zone's IANA name, and a `label`), `date`, `seconds`, `offsets`; it names nothing |
| `activity` | the last entries of what happened (`GET /history/activity`; the web UI leaves out rule runs, sign-ins and motion), newest first, in its place and the places inside it (`place`, else the place it is in) or, off a place or given the home's own, in the whole home | `items` (1–20); it names no device |
| `filter` | the tiles of the devices of a kind, in a place and the places inside it, in a state, as they come and go | `kind`, `state`: on, open, offline, battery (under `below` %), any |
| `radar` | the home's rain radar (`GET /maps/radar`): its newest picture over the map around the home, when it was taken and the source's credit; its play button plays the last two hours, a tap opens the radar's page; wide, large (unless chosen) or the whole width | none; it names nothing |
| `map` | where the household and their things are now (`GET /map`, the topic `map`), as whoever looks at the card may see them, over the map with the home's zones (`GET /zones`); a tap opens the page Map; wide, large (unless chosen) or the whole width | none; it names nothing |
| `chat` | one conversation of chat: its pinned notes and its newest messages, and a field to write; on a wall panel in the panel's text size ([below](#wall-panels)) | `conversation` (a `cv_` id); it names no device or place |
| `camera` | a camera's latest still over the whole card ([below](#a-cameras-still)), its name, its age and what the camera reports; a tap opens it large, with a new picture on a button and the other cameras the person may see | none; it names a device, and its part when it has several cameras |
| `plan` | a floor's plan ([above](#a-floors-plan)) as it is now, without its devices' icons: its lamps as buttons that switch them, people as dots where a room sensor follows them, what is wrong marked in its room; large (unless chosen) or the whole width | none; its `place` is the floor, or the home for the rooms on no floor, and the floor last looked at in that browser when left out |
| `agenda` | next up in the calendars: today's events and tomorrow's (`GET /calendar/items`, the topic `calendar`), at the level of the person whose screen it is (a wall panel's person), with today's holiday; a tap opens the Calendar tab | `days` (1 or 2), `calendars` or a `set`, `items` (1–20); it names no device |
| `web` | a web page, in a frame that holds it ([the web UI](../development/ui.md#web-pages-on-a-card)); wide, large (unless chosen) or the whole width | `url`: `http` or `https`, at most 1,024 characters, without a name or password in it, and no address of the machine it is read on (`localhost`, a loopback address); it names nothing |
| `picture` | a picture with devices, values and buttons placed on it; large or the whole width (unless chosen) | `picture`: its id ([below](#looks-and-background-pictures)); `items`, at most 40: each its middle in percent of the picture (`x`, `y`), and a device (`device`, `part`), one of its values (`capability` and `value` too) or, without a device, a button whose `tap` opens a page or runs a routine or a scene; a `name` and an `icon`, and a `tap` in place of the device's own; the card names nothing itself |
| `marketplace` | a card someone made ([cards](cards.md)); any size its document names | `item`: the card, by its item's id; `devices`: by the ids in its document, the devices it is given (`device`, and `part`); `settings`: by id, what was set; it names nothing itself |

- **The Chat card** (`chat`) shows its conversation only to a reader who is
  a member of it; to anyone else it shows nothing, not even the
  conversation's name, which the browser never gets: every chat route and
  topic answers them `not_member`. Only a member places it: a layer saved
  with a Chat card added, or changed to name another conversation, whose
  conversation the saver is not in is refused (`404 not_member` with the
  card's place as `field`); a card kept as it was is not checked again. It
  never shows the row Home of Chat, nor a conversation while chat is off.

- **What a device card shows** (`CardValue`): a value of one of the
  device's parts (the card's part when `part` is left out). The first is
  the card's main value: large on a card that shows readings, first under
  the state on one with a state of its own. A total (a value with
  `statistics: total`, such as the energy used) can be shown as what it
  counted today, since midnight in the home's time zone (`total: today`).
  Without `show` a card shows its tile's own values
  ([the web UI](../development/ui.md#the-home-screen)).
- **When a card is shown** (`when`, `CardCondition`), and a place's
  section, a page and a badge: always, or while one test holds, or all of
  or any of several (`all`, `any`). The tests: who is home (someone,
  nobody, everyone asleep, a visitor, on holiday); the sun down (after
  sunset or before sunrise) or up; a value of a device above or below a
  number or equal to a state; the time of day and the days of the week
  (`time`: from a time until another, across midnight when the first is
  the later, the hours after midnight counting as the day it began; or
  whole days), in the home's time zone; the home's mode; the person
  viewing, or a group they are in, directly or through a group inside it
  (`Session.groups`); the kind of screen: a phone (a browser narrower
  than 600 px), a wide screen, a wall panel. `all` and `any` hold 1 to 5
  each; one inside another holds tests only, and a condition holds 5
  tests at most. The screen evaluates it in the browser from the live
  values, the household, the home's sun times (`System.sun`) and its
  clock, with a timer for the next moment a time changes it; the core does
  no work for it. A card whose condition does not hold is not shown,
  except while arranging. Without the home's location the sun's condition
  holds; a value that is not known does not, nor does who is home or the
  mode for a visitor. A place's or a page's `when` of `null` shows it
  always, whatever a layer before says.
- **What a tap and a hold do** (`tap`, `hold`, `CardAction`), on any card
  but a group, a button, a text, a clock, what happened, a rain radar, a
  map, a Chat card, a floor plan, a web page, a picture and a card someone made,
  whose tap is their own or who have none: `switch`, the
  card's own (a tile switches its device, or does what its tile does; a
  camera card opens its picture large; another card opens what it shows); `open`, the device's page (a room
  card's: the room's); `page`, a page of one's own; `run`, a routine or a
  scene, asking first when it commands a protected kind. Left out, a tap
  is the card's own and a hold opens the device.
- **The filter card** (`filter`) shows a tile for each part that fits,
  in name order, at the card's size, and follows the devices as they come
  and go and as their state changes: of its `kind` (every kind when left
  out), in its `place` and the places inside it (the place it is in, the
  whole home on a page or among the favourites), in its `state`: switched
  on; open (a door, a window, a blind, a valve); a device that does not
  answer; a battery low or under `below` % (20 when left out); any. It
  holds 60 tiles at most. The browser fills it from the live values; the
  core keeps only the card.
- **The top of the screen:** `status_lines` (the short summary from the
  devices under each room's heading and the home's at the top, shown
  when no layer says), `badges` (which badges, in order: the home's
  mode, who is home, the alarm, the weather, energy, alerts; all when no
  layer says) and `badges_when` (a badge's condition, by badge).
  `alerts` is the alerts strip above the home's status line,
  shown only while something is wrong, at two levels: an **Alert** for an
  alarm going off, water, smoke or carbon monoxide found; a **Warning**
  for a device that does not answer and has not been heard for 10
  minutes (with since when it was last heard), one that left its network
  (since when), a low battery, a module that stopped, and a rule or
  routine that keeps failing ([rule health](rules.md#rule-health): it no
  longer checks, or most of its last runs, two at least, ended in an
  error or with problems), this last for someone who may configure the
  home.
- **Often used now** (`often_used`): a row after the favourites of the
  devices the person uses most at this part of the day, up to 4 on a
  phone and 6 on a wide screen, each shown with its card from its place,
  the favourites among them left out (`GET /people/{id}/often-used`,
  [below](#often-used-now)). Favourites never move for it.
- **Rooms as cards** (`room_cards`): each floor's rooms as room cards,
  each opening its room's page, in place of the rooms' sections; the
  floors' own devices and the whole home stay as they are. Offered once
  in a home of more than 12 rooms; nothing switches it but a person.
- **A place's status line** (`places.<id>.status`, `StatusItem`): what
  it says, in that order, those with something to say and four at most:
  water found, smoke or carbon monoxide found, the average temperature,
  the lights on, doors and windows open, locks unlocked, players playing,
  the average humidity; nothing when empty. When no layer says, all eight
  in that order. The whole home's place has the line at the top of the
  screen too.
- <a id="the-air-of-a-place"></a>**The air of a place**: its average
  temperature and humidity, in its status line and on its card, are of the
  parts that measure its air. A part that measures one of them counts
  unless its kind (its own, else its device's) says that it measures
  something else: an appliance (`fridge`, `oven`, `cooktop`, `hood`,
  `washer`, `dryer`, `dishwasher`, `coffee_maker`, `water_heater`), a
  `heat_pump`, a computer or a device of the home network (`computer`,
  `nas`, `router`, `access_point`, `network_switch`, `ups`, `printer`,
  `media_server`, `dns_filter`), a meter (`power_meter`, `grid_meter`,
  `home_meter`, `gas_meter`, `water_meter`, `heat_meter`), a
  `home_battery`, a `solar_inverter`, an `ev_charger`, a `car` and the
  `weather`. A place where nothing is left to count has neither. A sensor
  outdoors counts in its own place and in those around it: no kind tells
  it from one indoors.
- **Sizes** are grid units: `small` 1×1, `wide` 2×1, `large` 2×2, `full` the
  whole width. Left out, a card has its type's size: wide for a room, a
  graph, a forecast, a player, a thermostat, a list, energy, activity, what
  is due today, the agenda and a camera, large for chores, the rain radar, a
  map, a conversation of Chat, a floor's plan and a web page, the whole width for
  a text and a picture, small for the rest. The rain radar, a map, a conversation and a
  web page are never small, a floor's plan and a picture neither small nor
  wide. A card someone made is added at the first size its document names.
- **A device's card** in its place is changed by its id and stays a card
  of that device, of a type that is a device's own (`device`, `forecast`,
  `media`, `thermostat`, `list`, `camera`); it is hidden with the device's id. A
  change for a device that left the place is passed over. A card a layer
  adds may show any device, a page's included; a list of added cards holds
  one card of type `device` per device and part.
- **Format 1**, the arrangement before layers (one whole document per
  person or for the home, with `room_order`, `hidden_rooms`, and per place
  `order`, `hidden` and `cards`), is converted to format 2 by the core
  when it starts, for every document it holds, and for one sent with `PUT`
  or brought in with a home: the home's over the generated screen, a
  person's over the home's layer. Only what equals the screen below is
  dropped; the rest becomes changes, added cards, hidden ones and moves,
  so the screen shows as it did. Where the core cannot be sure of a
  place's automatic order as every browser sorts it (two devices of one
  name, or names beyond plain letters, digits and spaces), that place
  keeps its whole order as moves.
- **Limits:** a document of at most 64 KiB, its layouts per kind of
  screen included, each held to the limits of a layer, its card ids unique
  in it; 50 favourites; 200 places in
  `places`, and 200 moves, hidden and shown in `rooms` and in
  `page_order` each; per place 500 cards added, 500 changed and 500 each
  of moves, hidden and shown; 20 pages, each with 100 of each; names of
  60 characters, a note of 500; 4 values on a device card, 4 in a graph;
  20 entries on an activity card; 40 things on a picture; 8 kinds of device
  on a card someone made with 20 of each, and 12 settings, a text of 200
  characters; a condition of 5 tests in two levels at
  most; ids of 64 characters (a card's of 129). A document beyond them, or with a card
  that does not fit its type, is refused with `invalid` and its place as
  a JSON Pointer (`/places/p_living/add/3/options/show`).

### Looks and background pictures

- **A look** (`look`, `ScreenLook`) is a ready-made theme (`homesm`,
  `ocean`, `violet`, `rose`, `sunset`, `graphite`, `night`), an accent colour
  of one's own (`#rrggbb` in small letters) and light, dark or as the device
  is set (`mode`: `light`, `dark`, `auto`). It holds for the whole app, not
  only the home screen. The core keeps the choice; the browser makes every
  colour from it and keeps each text readable
  ([the web UI](../development/ui.md#looks)). A person's own is in their
  layer, the one for everyone in the home's.
- **A background** (`ScreenBackground`) names a picture, how strongly the
  page's own colour covers it (`dim`, 0 to 90 percent, 35 when left out) and
  whether it is out of focus (`blur`).
- **The pictures** of backgrounds and of picture cards are kept by the core:

| Request | What it does | Who |
|---|---|---|
| `POST /screen/pictures` | keeps a picture and answers its id (`201 {"picture": "pic_…"}`); the body is the picture, a WebP, JPEG or PNG by its first bytes | anyone signed in |
| `GET /screen/pictures/{id}` | the picture; it never changes, so it is served with long caching | anyone of the home |

  A picture is at most 512 KiB (`too_large` above), and a home keeps 60
  (`limit_reached`, `screen_pictures`). The page makes a photo smaller before
  it sends it, which also takes out where it was taken; the core does no
  image work. They are in `home.db`, so they are in a backup; a home that
  moves leaves them behind, as people's pictures. One that no layer names a day after it came is removed
  when the next one comes, and when the core starts.

### Cards people made

What a card is, how one is made and what holds it is in
[cards](cards.md). The core keeps their files, for the whole installation:

| Request | What it does | Who |
|---|---|---|
| `GET /cards` | the cards that are here (`MadeCard`): each with its item's id, whether it is the installation's `own`, its `address` and its document | anyone signed in |
| `POST /cards` | adds a card of one's own from its file, the body, as `text/html`. Its item is `my_home.` and its id; one with the same id takes the place of the one before | administrators of the installation |
| `DELETE /cards/{item}` | removes one of one's own. One from the marketplace is removed [there](#the-marketplace) (`not_found` here) | administrators of the installation |
| `GET /cards/{item}/{address}` | the card's page, for its frame, with HomeSM's script and styles in front. At the card's `address` it is served with long caching; at another, as it is now | anyone signed in |

- A file is at most 60 KiB (`too_large`), and an installation keeps 100
  cards (`limit_reached`, `cards`). A file that is no card is `invalid`, with
  what is wrong and where in `detail`.
- A page is served with `default-src 'none'` and `sandbox allow-scripts`, and
  only a page of HomeSM's may frame it.
- When a card comes, changes or goes, open pages hear it on the topic
  `screens`, with the owner `cards`. A screen that shows a card that went
  keeps it and shows nothing in its place.

### Pages made by others

What a shared page is, is in [shared pages](pages.md). The core keeps those
that were installed from [the marketplace](#the-marketplace), for the whole
installation, and **`GET /pages`** answers them to anyone signed in
(`SharedPage`): each with its item's id and its document, in the order of
the items' ids. The browser fills a page's blanks with what the person chose and
adds it to their screen as a page of their own; the core is told of no blank.
An installation keeps 100 pages (`limit_reached`, `pages`). When one comes,
changes or goes, open pages hear it on the topic `screens`, with the owner
`pages`.

### Pages an AI assistant drafted

A page an AI assistant drafted for a person ([MCP](mcp.md#drafts-of-pages))
waits for that person alone:

| Request | What it does | Who |
|---|---|---|
| `GET /screen/drafts` | the pages that wait for the one who asks (`PageDraft`), the oldest first: each with its document, which assistant drafted it, why and when | anyone signed in, their own |
| `DELETE /screen/drafts/{id}` | deletes one | the same |

- A person's own screen (`GET /people/{id}/screen`) says how many wait for
  them (`drafts`), and the topic `screens`, with the owner `drafts:<person>`,
  that they changed.
- There is no request to approve one. The browser adds the page to the
  person's layer as it adds any page, saves it with `PUT
  /people/{id}/screen`, and then deletes the draft: what is on a screen is
  what was saved as one, with the checks of every save.
- The core checked that what a page names was there when it was drafted. A
  card whose device has gone since is not shown, as on every screen.

## Wall panels

A browser on a wall becomes a wall panel in the browser itself (the web
UI's panel mode, kept there); an administrator may also make it a panel
HomeSM knows (`/panels`, `Panel`, `pn_` ids), so that the panel has a
screen of its own and is set up from anywhere:

- **What HomeSM keeps:** a name; what it starts on (`start`: the home
  screen, a page of the home screen with its `page`, the Plan page, or the
  Calendar tab as a family board with its `calendar` options: today and up
  to 6 days after it, today's chores from Lists beside them, one of the
  panel person's sets, the events' reminders as they fall due, and back
  to today after 2 minutes nobody touched it; or, with `view` `kids`, the
  Kids view at the panel person's level; or the Energy page with its
  Overview, `energy`); the person of its own it is
  signed in as (`person`, "Kitchen panel"), whom `GET /people` marks
  `panel` for everyone, so that the pickers of whom an event or an item is
  for leave them out;
  whether a clock shows once nobody has touched it for two minutes
  (`clock`, on unless chosen), and whether the home's photos show behind it
  (`photos`, on unless chosen); whether it has a PIN (`pin`); and its own
  layer of the home screen, `panel:<id>` ([above](#the-home-screen)),
  which goes on the home's layer. Administrators make, change and remove
  panels; anyone of the home reads one and its layers, since the browser
  that is the panel shows them whoever is signed in there. Removing a
  panel removes its layer; a browser that was it stays a wall panel of its
  own.
- **The PIN** (`PUT /panels/{id}/pin`, `DELETE` to take it away): 4 to 8
  digits, kept hashed as passwords are, never in an answer, a version or a
  package. `POST /panels/{id}/leave` with it answers 204 when it is the
  panel's; it leaves panel mode on that browser and nothing more: it signs
  no one in and changes no right. Five wrong ones in a row and the panel
  takes none for a minute (`too_many_attempts`, with `retry_after_s`).
  Holding the lock and signing in always leaves a panel too.
- **The home's photos.** While nobody touches a panel, by day, it shows the
  home's photos one after another, its clock small over them: one album for
  every panel of the home, those kept in a browser alone too. A home without
  a photo has the clock alone.

| Request | What it does | Who |
|---|---|---|
| `GET /panels/photos` | the photos' ids (`pho_…`), in the order they were added | anyone of the home, signed in |
| `POST /panels/photos` | keeps a photo and answers its id (`201 {"id": "pho_…"}`); the body is the photo, a WebP, JPEG or PNG by its first bytes, at most 512 KiB (`too_large` above) | administrators |
| `GET /panels/photos/{photo}` | the photo; it never changes, so a browser keeps it for a week | anyone of the home, signed in |
| `DELETE /panels/photos/{photo}` | deletes it at once; it is not brought back | administrators |

  A home keeps 50 (`limit_reached`, `panel_photos`). The page makes a photo
  smaller before it sends it, which also takes out where it was taken; the
  core does no image work and reads a photo only when it is asked for. No
  tool's token reads them. They are in `home.db`, so they are in a backup; a
  home that moves leaves them behind, and they go with a flat's residents
  who move out. The topic `screens` says when they change (`owner` `photos`).
- **A conversation on the wall.** A panel shows one conversation through the
  Chat card ([above](#the-home-screen)), with the session of the person
  signed in on that browser, who must be a member: putting a conversation on
  the wall is that person's choice. The panel's layer takes a Chat card only
  while the panel has a PIN, so that leaving panel mode needs it
  (`invalid` otherwise), and a panel whose PIN is taken away shows none; the
  step that puts it there says "Whoever leaves panel mode here can read all
  of your conversations."
  - In panel mode the card offers only reading, writing, and changing or
    removing what was written at that panel in the last 5 minutes. It offers
    no reaction, no pin, no button (the home's buttons are shown without
    action), no change of other messages, members or settings, no "Who reads
    this", no search and no saving, and the page sends none of these; a
    button's answer sent as from a panel (`?panel=`) is refused
    (`403 forbidden`). It shows nothing else of the person's chat: no
    overview, no alert, no count. It moves no read mark, sends no writing
    mark and clears no notification of that person; the core holds this
    too, for the page names the panel on its event connection
    (`?panel=`, [below](#the-event-connection)) and on a read mark
    (`403 forbidden`). A camera's still shows only when that camera's card
    is on the screen the panel shows
    ([above](#chat-kept-in-homesm)).
  - What is written there asks "Who is writing?", with the conversation's
    members' faces and "Someone", and is sent with `via`: the panel and the
    member chosen (`as`), or none for Someone. It is shown as "Mum, at the
    Kitchen panel, on Dad's sign-in": the core stores whose session wrote it,
    and the panel's name is the one the hub knows. The chosen name is a
    label, not a proof: such a message gives nobody's rights, starts no
    automation and answers no button.
  - Within its 5 minutes it is changed and removed at that panel
    (`?panel=`). After them it is removed only by who runs the conversation,
    or in a direct conversation by the person whose sign-in the panel uses;
    erasing one's own messages includes those written at a panel on one's
    sign-in.
- **Following a change:** the topic `screens` says when a panel, or the
  home's or its layer, changed; the panel reads itself again. Nothing runs
  per view: a panel reads itself and its layers once a page load.
- **The record of changes:** `panel.added` and `panel.changed` (undone
  like any change), `panel.removed` and `panel.pin_changed` (not undone;
  the PIN is said to have changed, never what it is), subject the panel,
  the version its `name`, `start`, `page` and `clock`. Its layer's saves
  are `screen.changed`, subject `panel:<id>`.
- **Limits:** 20 panels in a home (`limit_reached`, `limit` `panels`); a
  name of 1 to 40 characters; one count of wrong PINs per panel, kept in
  memory; a message written at a panel changed there for 5 minutes.

## History and statistics

`GET /history/samples` answers one value's history over a range
(`Series`): its readings as they were stored (`resolution=raw`), or its
statistics per 5 minutes (`5m`) or per hour (`1h`), which the core works
out from the readings as they pass
([architecture.md, "Inside `stats.db`"](../architecture.md#inside-statsdb)).

- **A statistics point** is `[time, mean, min, max]` for a measurement (a
  temperature, a power), `[time, sum]` for a total (energy, water, a
  count): what it counted in the period, never the meter's reading, and
  `[time, change]` for a net register (`statistics: net`): its signed
  change in the period, by the rules for totals except their drop rules
  (below, "Totals you can trust"). A row with flags has the words of its
  flags after its figures, lowest bit first: `[time, 250, ["spread"]]`.
- **What is not written yet** is in the answer: the readings and state
  changes that wait for the next batch, each once, beside those
  stored; and the periods that ended and wait for the batch, and the one
  that runs, each in place of a stored row of its period, as `GET /energy`
  counts them: the hours a gap's energy was spread over are there from the
  reading that ended it, never the newest of them alone.
- **How long:** hourly rows are kept for ever, 5-minute rows 10 days, as
  long as history. `5m` asked further back gives the hourly rows there,
  with what is not written yet of those hours in their place and no
  5-minute period among them, and `hourly_before` says from when the points are 5-minute rows (a whole
  hour); without it every point is one.
- **Totals you can trust.** A total's readings are judged one by one
  against its base, its highest reading so far, by the rules of
  [architecture.md, "Totals"](../architecture.md#totals), and each row says
  what happened in its period with flags (`StatisticFlag`):

  | Flag | What happened |
  |---|---|
  | `noise` | a small drop was ignored: at most 1 % of the base, or 100 Wh, 10 L or 0.01 m³ if that is more; the climb back is not counted again |
  | `rebased` | a small drop that lasted 24 h moved the base to the new reading |
  | `reset` | the meter started again (a reading at most 10 % of the base): its new reading counted in full |
  | `suspect` | a drop that is neither: nothing counted, and the new reading became the base; or, within a day of a reset, a reading back at the level from before it: the meter never started again, and its climb back was not counted |
  | `too_fast` | a step faster than the part's limit was dropped: 4 kW for a smart plug; for a grid part 1.6 × the home's main fuse, `amps` × `volts` × `phases` (27.6 kW for 3 × 25 A at 230 V), and for a home part that or 43 kW, whichever is higher ([Energy](#energy), "Phases and the main fuse"); 43 kW for both while no fuse is set; 1 MW for other energy, 200 L/min, 12 m³/h; a step is timed from the first reading of the level it starts from, so a meter read every second in steps counts every step |
  | `older` | a reading older than the period that runs was dropped (measurements too), or a total's reading older than the reading before it |
  | `spread` | the period holds a share of a gap whose silence had a cause (the device was offline or the value could not be had at some moment of it, or the core was not running): one or more whole hours passed with no reading, and what was counted between the readings is spread evenly over the time between them, up to 7 days; or, brought in (`brought_in` too), a share of what a file's meter readings rose by across readings it does not have ([Bringing in history](#bringing-in-history)) |
  | `gap` | the period holds what was counted over a gap longer than 7 days whose silence had such a cause |
  | `no_power` | a part that measures only power was silent for more than an hour, and its energy-from-power helper counted nothing for that time |
  | `restarted` | the core started in the period and went on from the row it had stored |
  | `replaced` | a meter was replaced in the period ([Energy](#energy), "Replacing a meter"): the old part counts the hours before it, the new one from it |
  | `brought_in` | the hour was brought in from a file from before HomeSM counted the part: a supplier's or grid operator's figures, or another smart-home system's long-term statistics ([Bringing in history](#bringing-in-history)) |
  | `corrected` | a person corrected the hour ([Energy](#energy), "Correcting an hour"): marked it wrong, zeroed it, or spread its energy or a share of another hour's into it; the hour reads "corrected on 3 Dec by Amy" from its fix |

  A net register (`statistics: net`) skips the drop rules alone (`noise`,
  `rebased`, `reset`, `suspect`): a fall is what it gave out, counted. It
  keeps the rest: a step whose mean power is above the part's limit, either
  way, is dropped and flagged `too_fast`, so a net counter that starts
  again at 0 from a large reading counts nothing; an older reading is
  dropped, a gap is spread, and its reading closes the period that ends at
  it.

  A total's reading is the meter's level at its moment, so it closes the
  period that ends at it: one stamped exactly on the start of 5 minutes or
  an hour counts in the period before, as its newest reading. A DSMR 4 gas
  meter's reading stamped 18:00, the use up to 18:00, counts in the hour
  from 17:00, and a day's total runs from midnight to midnight. A
  measurement's reading on a period's start is that period's.

  An hour the core stopped in goes on from its row when it starts again,
  so the row holds the whole hour; started again after a longer stop, the
  first reading's step is a gap's, spread from the end of the newest
  stored 5 minutes, and the hourly and 5-minute rows give the same hours.
  Hours that ended can therefore change when a gap's energy is spread
  over them. A gap's energy is spread whatever its silence's cause; a
  device that stayed online and did not change (a plug that reports on
  change) gets its even share with no flag. A cause holds until its last
  moment (the core's start, the device or its module back, the moment a
  value could not be had): a reading stamped before it, which the module
  had while the core or its connection was away, leaves the cause for the
  silence after it; the reading a device comes back with ends it. A
  reading stamped after the
  core's clock is taken as read now.

## Energy

`GET /energy` answers what the home's device parts used and what that cost
over a period (`EnergyUse`): the home's totals, what it drew from the grid
and returned to it, each day, each part the most costly first, the
parts that could be given an estimate, and its gas, water and heat
(below, "Gas and water", "Heat"). The core works it out by the parts'
roles, a closed day from the document it keeps for the day and the other
days from the hourly statistics when asked, with the same figures either
way
([architecture.md, "Energy"](../architecture.md#energy)), so the Energy
page, a device's page and any other client read the same figures. The
topic `energy` of the event connection carries the home's power now
(below, "Live").

### Energy is a switch

Energy is a switch of each home, **off** until an administrator of the
home turns it on: a new home starts off. `System.energy_on` says whether
it is on, to a person who is signed in, and every open page follows it on
the topic `system`; `PATCH /system` with `energy_on` turns it (alone in a
request, any administrator of the home, a flat's too). Turning it is a
change of the home in the record of changes (`energy.on` or `energy.off`,
subject `energy`, the home's id), undone like any.

- **Off, nothing of energy runs for the home:** no Energy device is made or
  kept up to date (one it has keeps its history, its values unknown), no
  live state, no day rollup or charging sessions, no budget check, no
  forecast read, no alert, no weekly line or monthly letter, no power hunt
  or power-down hour falling due, no calibration (one that runs stops, its
  part put back, as `DELETE` stops it). A home removed is followed the
  same way. With no home on, none of energy's tasks runs at all, not even a
  sleeping timer. The home's
  readings and their history are kept as always.
- **Every energy request** of a home with energy off answers
  `409 energy_off`, the same for each, before the route's own check of
  rights: a person signed in who may not use the route at all gets
  `energy_off` too, not `403` (a request without a sign-in still gets
  `401`): every route under `/energy`, the
  topic `energy` (an `error` frame), and the Energy device in an AI
  assistant's tools (MCP, [mcp.md](mcp.md)). A rule that reads the home's
  Energy device in a trigger or a condition does not fire and its
  condition does not hold, since those values are unknown
  ([rules.md](rules.md), "A value with no reading"), and its entry says so
  (`AutomationEntry.state.energy_off`).
- **Off keeps everything:** the closed days, their summaries, the Energy
  device's history, the tariffs, roles, estimates, budgets, alerts' settings
  and every other setting. Turned on again, energy goes on from there: the
  rollup makes the closed days missing since from the hourly rows, by the
  same path that makes a day again, so every answer is the one it would
  have been had it never been off, but for what only the 5-minute rows hold
  (a day's profile, its quarter-hour prices, its peaks), which a day closed
  more than 10 days before it is made no longer has, as for a day brought in.
- **On, it works only when something changed.** The Energy device's
  figures are worked out on the minute when one of what they read changed
  (a reading of a part that counts energy, a price, a device, a place, a
  tariff, an alert's settings), when a boundary passed that changes them
  (the hour and the day where the home has a device in an energy role or a
  price that moves by the hour, a tariff that takes over, the 5-minute step
  of above usual while the home has a usual and of the budget while it has
  one, 10:00 for far above usual, a meter turning silent, an alert's quiet
  ending), and every minute only while they move by time alone (a part
  with an estimate that counts, water running, a capacity hour running,
  solar against its forecast, phases' loads, an alert's condition holding).
  A home with energy on and no device in an energy role does no periodic
  work. The answers are those that working them out every minute would give.
- **A `home.db` of a format without the switch** is upgraded at start, and
  the switch is then on for each home that
  has energy data (a closed day, a tariff, budget, alert setting, fix,
  bill, power hunt, power-down hour or forecast of its own) or a device in
  an energy role (a meter or a plug that measures power, the sun, a
  battery, a charger, a part with an estimate, gas, water or heat, a price
  or a solar forecast), and off for the others.

- **The period** is the day, the week (Monday to Sunday), the month, the
  year or the electricity billing cycle in the home's time zone (`period`)
  that holds `at`, now when left out; or `from` to `to` in whole hours
  (from the start of the hour `from` is in to the end of the hour `to` is
  in), over at most 400 days. A billing cycle (`billing`) runs from the
  local midnight of the home's billing day (`billing_day` of its
  `electricity` tariffs, [Tariffs](#tariffs)) to the next cycle's; with no
  billing day set it is the 1st, and a cycle is the calendar month. A
  billing day past a month's end falls on the month's last day: with the
  31st, cycles start on 31 January, 28 February (29 in a leap year),
  31 March and 30 April. A day the clocks change has 23 or 25 hours, and
  all of them count. Statistics are kept by UTC hour, and an hour counts
  in the day it starts in: in a time zone whose offset is not whole hours
  (India's +05:30) the hour across midnight counts in the day before.
  `as_of` is the instant the figures run to, the earlier of now and `to`:
  now while the period runs, `to` once it has ended. The period comes by
  day (`days`, `group=day`, the default) or by month (`group=month`):
  `months` has each local calendar month of the period that has begun,
  cut to the period (a billing cycle from 15 November: 15 to 30 November,
  then 1 to 14 December), oldest first, with its `start` and `end`, its
  measured and estimated energy, the energy's `cost` and its standing
  charges (`fixed_cost`), and drawn, returned, produced, charged,
  discharged, home use and the credit as a day has them, counted as the
  days are, so a year's balance is there by month; `days` is then empty.
  A year by month is twelve entries in place of 365, and a chosen period
  of 400 days at most 15.
- **Comparing** (`compare`): the answer adds `compare`, the same answer
  (an `EnergyUse`) for another period, worked out as the one asked is: for
  the same person and their rights now, the same `device` and the same
  `group`, with `unmetered` empty (the parts that could be given an
  estimate are the home's now) and no `compare` of its own.
  - `previous`: the period of the same kind just before, the day, week,
    month, year or billing cycle before; for `from` to `to`, as many hours
    ending at `from`.
  - `last_year`: the same local dates a year before, 29 February taking
    28 February: the same day, month or year a year before; for a week,
    the Monday-to-Sunday week that holds the date a year before its
    Thursday, whichever instant of the week `at` names (it shares 5 or 6
    of the week's dates); for a
    billing cycle, the cycle that starts in the same month a year before
    (with the 30th, 30 January to 28 February 2029 meets 30 January to
    29 February 2028); for `from` to `to`, each at the same local date and
    clock time a year before.

  While the period asked runs (now before `to`), the compared one is cut
  at the same moment, named in its `cut` (and its `as_of`): on the same day
  of the period, counted from its start, at the same local clock time as
  now; for `from` to `to` with `previous`, as many hours ending at `from`,
  at its start plus the time the asked period has run, so both have run as
  many hours. A clock time that does not exist that day takes the first after
  it (02:30 the night the clocks go from 02:00 to 03:00: 03:00), one that
  comes twice its first; a day past the end of a shorter compared period
  takes that period's end, so on 31 March February counts whole, and a cut
  is never before the compared period's start. For a day, week, month,
  year or billing cycle (and `last_year`), a clock change between the two
  periods changes nothing: they are cut by local clock, not by elapsed
  hours, so today at 14:05 meets yesterday at 14:05 also when the clocks
  changed yesterday. The compared period's hour the cut falls in counts by
  its share before the cut (5 minutes of 60 at 14:05), as an hourly figure
  is all a past hour has, so today's 5 minutes meet yesterday's; a cut at
  the compared period's end leaves it whole, its last hour too (in a time
  zone of half hours that hour starts inside it). A period
  that has ended is compared whole, and a compared period that runs, as
  today is for tomorrow (a period that has not begun is not cut), to now.
  The compared period is never refused, nor given fewer hours, for what
  the period asked is allowed: it may span 401 local days (as many hours
  across a change of the clocks, the same dates a year before across a
  29 February), and it has `hours` whenever the asked answer has them, up
  to 49.
- **Measured energy:** what each part with `energy_meter` counted each
  way (`imported` and `exported`, below, "Directions"), each by its role
  (below, "Roles and the device tree"),
  counted in each hour, by the rules for totals
  ([above](#history-and-statistics)): a meter's small step back is no
  spike, a reset counts the new day, an hour with no reading holds its
  share of a gap; and what each EV charger (`ev_charger`, `energy`)
  charged, by the same rules; a charger's part that also has
  `energy_meter` is counted once, by its meter. A part that measures power
  only is counted by an
  energy-from-power helper (`/devices/helpers`, type `energy`): the helper
  is the part counted, it names the part whose power it counts (`counts`),
  and asked for that device (`device`) the helper is in the answer. A part
  has one such helper: a second is refused when it is made (`409
  conflict`), and of two that an older core let be the first by id
  counts, the other found and not used (`second_helper`). It
  counts the mean of two readings of the power for the time between them,
  and nothing across a silence of more than an hour (`no_power`); while
  nothing is used, it reads its total again at least every 5 minutes, so
  the hours a device is off are no gap. Its total is shown to 0.1 Wh, and
  what a step counts beyond that is carried to the next step, so a low
  power read every second still counts. A helper on a part that counts its
  energy itself (its energy meter, or a charger's energy charged) counts
  the hours before that meter's first stored hour, and the meter the hours
  from it, so each hour's energy is counted once: by the hour asked, never
  by what the meter says now, so a meter that only ever said it does not
  know, and then starts to report, takes nothing from the hours before it.
  The hour the meter's first row falls in counts the meter alone: what the
  helper counted in it before the meter's first reading is not counted.
  Asked for the helper alone, and for someone who may not see the part,
  the helper has every hour. Other helpers (a meter per period, a sum)
  count again what a meter counted, and are left out. A meter's hours
  brought in from a file, from before HomeSM counted it ([Bringing in
  history](#bringing-in-history)), are its hours like these.
- **What the figures rest on** (`flags`): how many hours of the period
  have each statistics flag, over the parts the figures come from, an hour
  once however many parts have it: with the home's figures (`home`), the
  parts of its balance or its home part; otherwise the parts counted. Left
  out when no hour has one, so a UI says "2 hours hold energy spread
  across a gap" only when it is so.
- **Estimated energy.** A part that switches on and off (`onoff`) and
  measures neither power nor energy can be given its typical power when on:
  `estimate` (`EnergyEstimate`, in watts) of the part, set with `PATCH
  /devices/{id}` and `parts` by a person with `configure` for the device;
  `null` removes it, and a part that measures power or energy cannot take
  one (`invalid`). Its power may also be measured by switching it, on
  request ([below](#calibration-by-switching)). Its energy in an hour is
  that power times the time it was on in the hour; a light (kind `light`)
  with `level` counts at its brightness: at 40 % it counts 40 % of its
  power at full brightness. A light with `color` counts at its colour as
  well, as an RGB light lights a channel for each of red, green and blue:
  the mean of the three at full brightness, so full green counts a third
  of its power at white and yellow two thirds; once its colour temperature
  was set after its colour, it is white again. A part that draws power while off (a computer, a television
  on standby) is given that too (`off_watts`, at most 1,000 W): each hour
  it was not on counts it, from when its device was added up to now. The
  time on is what is kept, from the part's state as it changes, never the
  energy, so an estimate counts for every hour kept, before it was set
  too, and a new one replaces it everywhere. Estimated energy stays apart
  from measured energy wherever it shows: `estimated_wh` beside
  `measured_wh`, `estimated` on each part, "estimated" in the UI.
- **Constant power.** An estimate with `constant: true` draws its `watts`
  all the time, on or off: each hour since its device was added, up to now,
  counts `watts` times the share of the hour that falls in that time, as
  estimated energy priced like any other hour. The hours are the period's
  whole hours of UTC, as the statistics' are (from the first at or after
  its start, up to its end): in a home whose day begins on a half hour the
  hour across midnight counts in the day it starts in, so the days and the
  hours add up to the part's energy; power when off is counted by the same
  hours. The part is named in
  `parts` with `constant: true`. It is allowed on any part of a home's own
  device that measures neither power nor energy, and it needs no `onoff`
  (a router, a NAS, a doorbell's transformer); a part that measures power
  or energy cannot take one, and `off_watts` beside it is refused
  (`invalid`). A **load helper** (`/devices/helpers`, type `load`, with
  `watts` more than 0 and at most 10,000) is a device of its own for
  something HomeSM cannot see, a fridge or a boiler's pump, with a name and
  a room; its one part has no capability and no value. It is counted
  exactly as a constant estimate, estimated, here and in always on
  (below), from when the helper was added; nothing counts it as measured,
  and it never adds to a power now (the home card's).
- **Typical powers** a UI offers for a part with none (`unmetered`,
  `suggested_watts`), labelled as estimates:

  | Kind | When on |
  |---|---|
  | `light` | 8 W, an LED lamp |
  | `tv` | 80 W |
  | `fan` | 40 W |
  | `air_purifier` | 30 W |
  | `media_player` | 15 W |
  | `speaker` | 10 W |

  A plug or a switch has none: what is plugged in or wired to it is not
  known.
- **The price.** Each hour's energy is priced by the home's electricity
  tariff in force in that hour ([Tariffs](#tariffs)): the one whose
  `valid_from` is the latest on or before the local day the hour starts
  in. A `fixed` tariff gives its price; a `time_of_use` one the mean of its
  bands over the hour's four quarter hours, each by its own local time and
  day; a `device` one its device's price for the hour, then its formula:
  - that hour's mean price of the device's part `now` (value `price`,
    from its hourly statistics);
  - else the price it published ahead for the hour: part `hour_k`'s hourly
    mean in the hour `k` hours before, for `k` = 1 to 36, the nearest
    first;
  - else, for a device without parts `hour_1` … (a source that reports its
    price when it changes), its last price before the hour, which holds
    until it changes;
  - else the tariff's `fallback`; `fixed_price_hours`, given whenever a
    `device` tariff was in force in the period, counts the hours with
    energy priced so.

  `price` says how the hours of the period's days that have begun were
  priced, by the kind of the tariffs in force on them (`fixed`,
  `time_of_use`, `hourly` for `device`, `mixed` for more than one), and
  `price_device` the device of a `device` tariff (the newest one's). A
  device's prices are in its part `now`'s `currency` (EUR when it says
  none). A device whose currency is not the home's is not used: the answer
  gives `price_refused` (`device`, `currency`, `home_currency`) for a
  tariff in force on a day of the period, its hours take the tariff's
  `fallback` (counted in `fixed_price_hours`), and the tariff counts as
  `fixed` in `price`. Hours before the medium's first tariff's
  `valid_from` have no price: they cost nothing, and `unpriced_hours`
  counts those with energy. Without an electricity tariff (the home's own
  or the installation's default) only energy is given.

  **By the quarter hour.** An hour whose quarter hours' prices differ is
  priced quarter hour by quarter hour for a part with a meter while its
  5-minute rows are kept (10 days, [architecture.md, "Storage"](../architecture.md#storage)):
  each quarter hour's energy, the sum of its three 5-minute rows, at that
  quarter hour's price, so a part that used 1 kWh from 10:00 to 10:15 at
  0.10 and nothing in the hour's other quarter hours at 0.40 costs 0.10,
  not the hour's mean 0.325. A quarter hour's price is, for a `device`
  tariff, the mean of its part `now`'s 5-minute means in that quarter hour
  through the formula (now moves at each quarter hour), and for
  `time_of_use` the band in force in it; a quarter hour of no 5-minute row
  of the device takes the hour's price. The hour's energy stays its hourly
  row's, and only its cost moves: what of it the part's 5-minute rows hold
  is priced by their quarter hours, the rest (a quarter hour with no row
  of the part) at the hour's price. An hour whose quarter hours share one
  price costs exactly what it does by the hour; so do estimates, a `fixed`
  tariff's hours and every hour older than the 5-minute rows.
  `quarter_priced_hours` counts the hours with energy priced by their
  quarter hours, left out when there are none.
- **The grid's low-carbon share** (`grid.low_carbon`, `EnergyLowCarbon`,
  with a device that has `grid_mix`): the share of the energy drawn from
  the grid in the period that was low-carbon, in percent with one decimal.
  Each hour's share is the device's hourly mean, weighted by what was
  drawn in that hour; where both the drawn energy's 5-minute rows and the
  device's are kept, each quarter hour's, weighted by what was drawn in
  it. One kind for the whole period, named in `kind`: `fossil_free`
  (renewables and nuclear) or `renewable`, the one whose hours with a
  share hold more of the energy drawn, `fossil_free` on a tie. The device
  of a kind is the first by id of the installation's with that share (any
  home's: the share is the grid's, as a price is), named in `source`.
  `hours_missing` counts the hours with energy drawn and no share of that
  kind, which the share leaves out: a share not known is never counted as
  0. Left out when no hour of the period with energy drawn has a share;
  given with `grid`, to someone who may see a grid part.
- **Costs below zero.** At a negative price an hour's energy costs less
  than nothing, and every cost of the answer may be below zero; an hour
  without energy costs nothing, whatever its price.
- **Roles and the device tree.** Every part that counts energy has a role
  in the home (`EnergyRole`): `grid`, a meter of what the home draws from
  the grid and returns to it; `solar`, a solar inverter; `battery`, a home
  battery; `charger`, an EV charger; `consumer`, anything that uses energy
  (a plug, a circuit, an estimate); `home`, a meter of the home's own use;
  `gas`, `water` and `heat`, their meters. A role may have several parts. A
  part's settings are its `energy` (`PartEnergy`), set with `PATCH
  /devices/{id}` and `parts`, so the record of changes and its undo cover
  them: `role`, `parent`, `excluded` and a heat part's `made_by` (below,
  "Heat") by someone who may configure the home, `invert` by someone who
  may configure the device; left out they stay, `null` clears the role,
  parent, invert, exclusion, capacity and `made_by` (back to the default
  role) and keeps `declined`, `replaces` and `until`, and an object
  replaces the fields it names. `declined`, `replaces` and
  `until` are written by answers and replacements alone: in a `PATCH` they
  are `invalid`. A module never sets a role. `GET /energy/roles` names a
  part's parent only to someone who may see its device; to anyone else it
  says `parent_hidden`.
  - **Which roles fit a part** (`fits`): `grid`, `solar`, `battery` and
    `home` a part with `energy_meter`, an energy-from-power helper or a part
    that measures power only; `charger` any of those or a part with a
    charger's energy; `consumer` any of those, a part with a charger's
    energy alone included, or an estimate; `battery` also a part with
    `energy_storage`; `gas`, `water` and `heat` a part with their own
    capability. A role that does not fit is `invalid`. A part that measures
    power only counts its power in the live topic, and its energy only
    through an energy-from-power helper on it.
  - **A helper and the part it counts are one meter, set on the part.**
    The role, parent, invert and exclusion are the counted part's; the
    helper has none of its own (`PATCH` of a helper's part's `energy` is
    `invalid`, "set on the part it counts"). `GET /energy/roles` shows the
    part's settings on the helper (with `counts`), and the helper is the
    one `GET /energy` counts. The part's question, its exclusion and its
    waiting (counted nowhere) hold for the helper.
  - **A meter's phases.** A part that measures power only is a phase of
    its device's meter when its module declared no kind for it (a kind it
    declared is the part's own, even one equal to the device's) and its
    device has exactly one other part that
    counts electricity (an energy meter, a charger's energy), its meter: it
    takes no role by default, is never asked, is counted nowhere, and its
    power is the phase power of its meter (the live topic's `phases` when
    its meter is a grid part). It is listed in `GET /energy/roles` with
    `source: phase` and `phase_of`, its meter. A person may still set a
    role on it. A part that measures power only with a kind of its own
    (`grid_meter`, `home_meter`, `home_battery`, `solar_inverter`, an EV
    charger's, declared by its module) follows its kind's rule, as any part
    of that kind does, so a hybrid inverter's power-only solar or battery
    part is never a phase; any other takes `consumer` by default.
  - **Asked once, never set silently.** A part whose kind or capabilities
    look like a grid meter (kind `grid_meter` or `power_meter`, while the
    home has no grid part on another device), a solar inverter (kind
    `solar_inverter`), a home battery (kind `home_battery`, or a part with
    `energy_storage`) or a charger (`ev_charger`), whatever it measures,
    power only included, has no role until a person answers its question
    (`POST /energy/roles/answer`). A device is asked once for each role: one
    question covers its parts that ask that role (`parts`, at most 64, a
    micro-inverter system's per-inverter parts among them), and
    the answer names the device and the role asked. Until then they are
    found, not used: listed, counted nowhere, since a grid meter counted as
    a consumer would count the home twice. "Yes" gives the role to every
    part the question covers; "Not this one" records it in each one's
    `declined`, and they take `consumer`. A question is never asked again
    once answered. A part whose kind asks a role and whose role a person
    sets or clears is never asked again either: clearing it (`role: null`,
    or `energy: null`) is an answer too, which records the role it would be
    asked in `declined`, and the part takes `consumer`. Gas, water and heat
    take their role by themselves, and so does the home's first home use
    meter (below); every other part that counts electricity (plugs,
    circuits, estimates, energy-from-power helpers) takes `consumer` by
    itself. A default role is not stored: it follows the part's
    capabilities until a person sets one. An answer is in the record of
    changes as `energy_role.answered`, subject the device, its versions the
    whole energy settings of each part it covers, `declined` included; its
    undo puts them back through the core's own path, not through `PATCH`.
  - **Grid and home meters by kind.** A part of kind `grid_meter` (a smart
    meter or its reader, a clamp on the incoming cable, an inverter's own
    meter at the grid point) asks `grid`, as a `power_meter` part does,
    only while the home has no grid part on another device. While the home
    has one, a `grid_meter` part (a hybrid inverter's own grid meter beside
    the home's smart meter) is found, not used (`source` `found`,
    `unassigned` with `second_grid`), counted nowhere until a person gives
    it a role (`grid`, as a phase of the grid, or `consumer`) or excludes
    it: a second meter of the same grid is excluded. A part of kind
    `home_meter` (a meter of everything the home uses, such as an
    inverter's load meter) takes `home` by itself while the home has no
    other home part: a module that gives that kind is as sure of it as a
    gas meter is of gas. Of several, the one whose device was added first
    (then the lowest id) takes it; the others are found, not used
    (`second_home`) until a person gives them a role.
  - **`GET /energy/roles`** (`EnergyRoles`), for someone who may configure
    the home (`forbidden` otherwise): every part of the home the person may
    see that counts something, with its role, where the role comes from
    (`set` by a person or a yes; `default` from its kind or capabilities,
    also once it declined its question; `asked`, waiting for its question;
    `phase`, a meter's phase with no role set; `found`, a second grid or
    home meter waiting for a role), the roles it fits, its parent, invert,
    exclusion, whether it counts by a net register, `declined`, and a
    battery part's capacity (below, "Sun, battery and flows"); the
    questions waiting (`grid`, `solar`, `battery`, `charger`, `replaced`),
    the oldest first; the parts found and not used; the home's settings
    (`PATCH /energy/roles`). The questions show there and as the live
    topic's `questions`, to someone who may configure the home.
  - **The tree.** A part's `parent` is a part of the same home with the
    same role, or, for a consumer or a charger, a consumer part (a
    circuit). A cycle is `invalid`, its message naming the cycle, and so is
    a tree deeper than 8 levels. A circuit and the plugs below it count
    once: only top-level consumers and chargers add to the home's total,
    and each part below one is inside its parent's figure. `parts` lists
    them the most costly first whatever their parent, and a UI nests them
    by `parent`. Every level's rest is its energy less its children's
    (`rest_wh` of a part in `parts`); the home's rest (`rest`, "everything
    else") is home use less the top-level consumers and chargers. A rest
    below zero is given as it is, with a reason (`EnergyRestReason`):
    `estimates_high` (the estimated children alone make it negative),
    `timing` (within 2 % of the level or 10 Wh), `missing_source` (at the
    home: a part waiting for its question, or energy returned with no solar
    or battery part), else `meters_disagree`. A rest is never clamped. For
    someone who may not see a part's parent, the part counts as top-level
    and carries no `parent`, and the unseen parent's own energy is inside
    the rest, without a name.
  - **The home's figure** (`home`). With a grid part, home use each hour
    is drawn + produced + discharged + from the car − returned − charged:
    produced is the solar parts' `exported`, and a solar part's `imported`
    (its own draw at night) is home use. With a `home` part beside a grid,
    its difference from home use is `disagree_wh` (meters disagree).
    Without a grid but with a `home` part, home use is that meter's.
    Without either, it is the sum of the top-level consumers and chargers
    (`measured_wh` and `estimated_wh`), and the answer has no `home` and no
    `rest`. With `home`, `measured_wh` and each day's and hour's are home
    use, `estimated_wh` is 0 (the meters' count holds the estimates), and
    `energy_cost` is what was drawn (`grid.cost`), or with a home part
    alone, what it counted. Asked for one device, a part is a meter like
    any other: one with no role (waiting for its question, a phase, a
    second grid or home meter, excluded) leaves `role` out and gives its
    `source` (`asked`, `phase`, `found`, `excluded`). In the home's answer
    every part has its role.
- **Directions.** `imported` is energy into a part and `exported` energy
  out of it ([capabilities](capabilities.md#energy-gas-water-and-heat)): a
  grid part imports what the home drew and exports what it returned, a
  solar part exports what it produced, a battery imports what charged it
  and exports what it discharged, a charger imports what went into the car
  and exports what came from it. Both are counted for every part, and a
  part asked for one device gives both: `wh` what went into it,
  `exported_wh` what it gave out (an inverter's production, a charger's
  return), left out when 0. `invert` swaps them, and turns the part's
  power around, wherever they are read, never in what is stored. A net
  register (`energy_meter.net`, statistics `net`) is split by each step
  between readings into a rise (imported) and a fall (exported), and the
  part is labelled `net` wherever it is listed: in `parts`, in
  `grid.parts` and on `home.meter`. An energy-from-power helper counts
  power below zero into its own `exported`, with the same carry and
  silence rules as `imported`. With a grid part, the answer gives `grid`:
  `drawn_wh` and `returned_wh`, the cost of what was drawn at the import
  price, the credit for what was returned at the export price (`credit`,
  when the home has an `electricity_export` tariff, [below](#tariffs):
  fixed, a share of the import price of the same hour, or a device's price
  through its formula; a negative price gives a negative credit), its
  parts, each day's and hour's `drawn_wh` and `returned_wh`, and each day's
  and month's `credit`.
- **Several grid parts** (three phases, each a meter of its own) form one
  grid: each step's net energy (imported less exported) is added over
  them before it is split into drawn and returned, as a netting meter
  counts, by 5-minute step where 5-minute rows exist and by hour before,
  so one phase returning while another draws nets out (`grid.netted`). A
  home in a country whose meters do not net counts them apart, each way on
  its own: `phases_apart`, set with `PATCH /energy/roles` by someone who
  may configure the home, in the record of changes as
  `energy_settings.changed`, subject `energy_settings` with the home's id.
- **Phases and the main fuse.** The home's main fuse (`main_fuse` of its
  settings, `EnergyMainFuse`): `amps`, the current it is rated for on each
  phase (6 to 400), `phases` (1 or 3) and `volts`, the voltage of a phase
  against neutral (100 to 400; 230 when left out), set with `PATCH
  /energy/roles` by someone who may configure the home, `null` taking it
  away, and recorded as `phases_apart` is; left out until set.
  - **The limit** for the rules for totals ([Totals you can
    trust](#history-and-statistics)): a grid part's, and its
    energy-from-power helper's, is 1.6 × `amps` × `volts` × `phases`, a gG
    fuse's conventional fusing current, so a real peak of a few minutes
    above the fuse's rating is never dropped as too fast: 3 × 25 A at
    230 V is 17,250 W, and a step faster than 1.6 × 17,250 W = 27.6 kW is
    dropped and flagged `too_fast`. A home part's, and its helper's, is
    that or 43 kW, whichever is higher, since a home with solar or a
    battery uses more than its grid carries: 43 kW on 3 × 25 A. Both are
    43 kW while no fuse is set. A fuse set or changed holds for what is
    counted from then on: hours counted before stay as they are.
  - **The phases** (the live topic's `phases`, for someone who may see a
    grid part): each phase's power from the home's side ("Signs", below),
    with its current (`a`) and voltage (`v`) where its part measures them,
    a current never worked out from power. A phase comes from a phase part
    of a grid meter ("A meter's phases", above), whose power the grid
    part's `invert` turns around as it turns the grid part's; where the
    grid's meters have no phase parts, from the grid parts themselves when
    there are two or three (a meter for each phase); on a one-phase fuse,
    from the one grid part.
  - **Their numbers,** one rule for every phase: a part named `l1`, `l2`
    or `l3` is phase 1, 2 or 3 (as modules name a phase they know,
    [capabilities](capabilities.md#energy-gas-water-and-heat)); every
    other, in the order of their devices' adding, then their devices'
    ids, then the part's place among its device's parts, takes the lowest
    number that no part named for it and no phase before it has. Three at
    most: one that finds no number left is no phase. Phases of one number
    (the `l1` of two grid meters) are one, their power and current added
    and their voltage the mean. A Shelly Pro 3EM's `em_0_a`, `em_0_b` and
    `em_0_c` are 1, 2 and 3; three single-phase meters, each a device of
    its own, are numbered in the order they were added.
  - **A phase's load** (`load`): its current over the fuse's `amps`,
    where both are known: 15.5 A on a 25 A fuse is 0.62, and above 1 the
    phase draws more than the fuse is rated for.
- **Replacing a meter** (`POST /energy/roles/replace`, `from`, `to` and
  `at`, now when left out and never in the future): the new part takes the
  old one's role, parent and invert, and names the old part and the swap's
  instant in its `replaces`; the old part keeps the instant as its `until`.
  The old part counts the hours before the swap's hour and the new one
  that hour on; the swap hour is flagged `replaced`. What names a part
  follows it through the chain of its swaps, by hour: a child whose
  `parent` is the old part is inside the new one from the swap's hour,
  and a heat part's pairing with the electricity that made its heat
  follows a swap of either part (below, "Heat"). It is in the record of
  changes as `energy_role.replaced`, subject the new part's device, its
  versions both parts' energy settings; its undo puts them back through
  the core's own path, as an answer's does. A role part whose device
  reports a new serial asks whether its meter was replaced (`replaced`,
  one part a question: another part of the same device is asked once that
  one is answered); yes counts it as a new meter from the hour the
  question was asked. A part that an energy-from-power helper counts is
  named by itself, never by its helper, wherever a part is named in the
  roles: as a `parent`, in a replacement's `from` and `to`, in a
  question's `parts`, since its settings are the ones set. `GET
  /energy/roles` gives `replaces` and `until` beside the part's other
  settings.
- **Sun, battery and flows** (`solar`, `battery`, `chargers`, `flows`,
  `ratios`, `co2`). A home with a grid part has its balance worked out
  step by step: by 5-minute step where 5-minute rows exist, else by hour,
  and the steps summed; a closed day's flows are worked out before its
  5-minute rows are pruned. Home use is the home's figure above (drawn +
  produced + discharged + from the car − returned − charged). Produced is
  the solar parts' `exported` only; a solar part's `imported` is home use.
  For a hybrid inverter, produced is its solar part's, and the battery's
  charge and discharge are counted once, at its battery part: its AC
  output is no energy meter
  ([capabilities](capabilities.md#energy-gas-water-and-heat)). With the
  solar part on the DC side, the inverter's own conversion losses (about
  3 to 5 % of what passes through it) are home use: they fall into the
  rest, and into `disagree_wh` beside its load meter.
  - **The flows** (`flows`, `EnergyFlow`, from `grid`, `sun`, `battery` or
    `car` to `home`, `battery` or `grid`). In each step, what was returned
    came from the sun first, then from the battery; what charged the
    battery came from the sun first, then from the grid; the rest of the
    sun, of the battery's discharge and of what was drawn went to the home.
    The car is under the house: its charging is home use, so no flow goes
    to it, and what a car gives back (its charger's `exported`) flows from
    `car` to `home`. The measured streams stand: the flows out of a source
    add up to what it gave and the flows into a sink to what it took; in a
    step whose meters disagree, a stream's flows fall short of it by what
    no source covered, and the flows into the home never exceed its use.
    What no flow could place (returned beyond the sun and the battery,
    charging beyond the sun and the grid), summed by step, is
    `home.unplaced_wh`; above the timing threshold (2 % of home use or
    10 Wh) the rest's `reason` is `meters_disagree`, even with a rest above
    zero, unless it is `estimates_high` or `missing_source`, which it
    keeps.
  - **The sun** (`solar`): what it produced; what the home used straight
    away (`direct_wh`), what charged the battery (`to_battery_wh`) and what
    was returned (`returned_wh`); and what the home used of it in all
    (`used_wh`), straight away and through the battery by the battery's
    solar share. `saved` is the money the sun saved: what it gave the home
    at the import price of the hour it was used, and all energy returned to
    the grid by its solar share (the sun's straight away, the battery's by
    its mix's solar share as it gave it) at the export price. It is shown
    beside the costs and never taken off the net total.
  - **The battery** (`battery`, every battery part together): what charged
    it, by origin (`from_sun_wh`, `from_grid_wh`), and where its energy
    went (`to_home_wh`, `to_grid_wh`). Its contents are carried from step
    to step by origin, across days: a solar share, a cost and the CO₂ of
    each stored kWh. A charge adds its energy at its origin's (the sun's
    free and without CO₂, the grid's at that step's import price and
    intensity); a discharge takes the mix as it stands; `mix` is the mix at
    the period's end. `stored_change_wh` is the level's change times the
    capacity, and the losses (`losses_wh`) are each local day's charged −
    discharged − its change, summed over the period's days with a level at
    both ends, for a period of a day or longer, never for an hour; a day
    without one is left out, and the losses are then marked approximate
    (`losses_approximate`). Without a capacity, losses are given only
    between two day ends (the level at local midnight) at the same level
    at least a week apart, so they match the closed days' sums, marked
    approximate too. The
    losses take their share of the stored energy's cost and CO₂
    (`losses_cost`, `losses_co2_g`), shown on the losses' row; so does a
    discharge no flow placed (meters out of step), which leaves the stored
    energy as a loss.
  - **A battery's capacity** is its device's (`energy_storage.capacity`)
    or the one a person typed, which wins: `capacity_wh` of the part's
    `energy` (1 to 10,000,000 Wh), set with `PATCH /devices/{id}` by
    someone who may configure the home, only on a part whose role is
    `battery` (`invalid` otherwise). `GET /energy/roles` gives each battery
    part's `capacity` with where it comes from (`device`, `person`,
    `none`); while the device gives none, the core offers one from the
    battery's own history after its first week of full cycles
    (`offered_wh`), which a person takes with one tap. Until a capacity is
    known, losses are given only as approximate, for a week or longer.
  - **Chargers** (`chargers`): each charger part with what went into the
    car, what came back from it, its share from the sun, its cost (below)
    and its CO₂.
  - **Ratios** (`ratios`), each from 0 to 1; one whose divisor is not
    above 0 is left out, and one taken past 0 or 1 is given as 0 or 1. A UI
    puts each formula under an (i), in its own words:
    - self-sufficiency = sun used at home (straight away, and through the
      battery by its solar share) ÷ home use;
    - gross self-sufficiency (as SMA counts it) = 1 − drawn ÷ home use,
      clamped to 0–1, the battery's energy counted whole whatever charged
      it, so that it can be checked against an inverter's app; charging the
      battery from the grid can push it below 0, given as 0;
    - self-consumption = (produced − the sun returned straight away − the
      battery's energy returned to the grid × its solar share) ÷ produced.
  - **CO₂** (`co2`, with a device that has `carbon_intensity`, the first
    by id): drawn energy × that hour's intensity, counted once, when it is
    drawn. The battery's CO₂ per stored kWh only moves that CO₂ to the hours
    and devices that use the energy later, never adding it again. Returned
    energy earns no credit. The hours with energy drawn and no intensity
    are counted (`hours_missing`) and left out of the grams. The device
    whose intensity was used (`source`) is named only to someone who may
    see it; the grams are the home's for anyone who may see a grid part.
  - **Each day and hour** (`days`, `hours`) add produced, charged,
    discharged and home use beside drawn and returned: a UI's hour bars
    stand above zero for drawn, produced and discharged, and below it for
    charged and returned. The live topic gives the same of the moment, so a
    picture adds nothing up: `flows` (each source to each sink with power
    now, in watts) and `home.from` (those that end at the home), but only
    while nothing is produced, charged, discharged or given back by a car,
    so that all the home uses comes from the grid. At any other moment both
    are left out: splitting the moment's powers by these rules is designed,
    not built.
  - **Who sees them:** they are the home's figures, for someone who may
    see a grid part. A home with no grid part has no balance: `solar` gives
    only what was produced, for someone who may see a solar part, and
    `battery` only what was charged and discharged, for someone who may see
    a battery part, each the sum of the parts they may see.
- **What a part's energy cost** (each part's `cost`, the rest's, a
  charger's): its energy each hour at what the home paid per kWh that
  hour: what came to the home from the grid at the import price, from the
  battery at its mix's cost as it gave it, from the sun nothing, and in a
  flat the building's sun at its solar price ([Shared
  solar](#shared-solar)). In a home with no balance (no grid part), or
  with no solar part, no battery part and no building's sun, that is the
  import price. The parts, the rest and the batteries' losses add up to
  what the home's use cost, which differs from the cost of what was drawn
  (`energy_cost`) by the change in the value the batteries hold (what they
  hold at the period's end at its mix's cost, less what they held at its
  start at its cost then), by the batteries' energy returned to the grid,
  and in a flat by the building's sun at its price (`shared.solar_cost`).
  Each part and the rest also get their share from
  the sun (`sun_share`) and what their energy would have cost at the
  grid's import price each hour (`cost_at_grid_price`): the answer orders
  by `cost`, and a UI offers `cost_at_grid_price` as the second order. The
  standing charges and the credit for energy returned stay on rows of
  their own.
- **Charging sessions** (`GET /energy/sessions`, `EnergySessions`): each
  charging of a car at a charger part (role `charger`), for anyone who may
  see the charger, the sessions that started from `from` to before `to`
  (at most 400 days apart; with `device`, one charger's, and none for a
  device with no charger part), newest first and at most 200 a page, a
  page never ending between two sessions that started at the same
  instant; `more` says older ones follow, asked for with `to` at the
  oldest one's `start`.
  - **A session** runs from the charger starting to charge to the car
    unplugged: for a part with `ev_charger`, from its `state` `charging`
    with a car plugged in to `plugged` false, or without `plugged` to its
    `state` back to `available` (no car), so a car that pauses while it
    stays plugged in (on the sun's surplus, on a timer) charges in one
    session; for a charger part known by its power alone, without
    `ev_charger` (a car's charger on a plug that measures, given the role
    `charger`), from its power rising above 100 W to its last moment above
    100 W before 30 minutes below it, so what it draws on standby is no
    session's energy. A session over midnight is one session. The one that
    runs has no `end`, and its figures so far.
  - **Its energy** (`wh`): where the part has an energy total of its own
    (its `energy_meter`'s `imported`, the charger's `energy`), what that
    total rose by over the session, by the rules for totals; else the
    charger's `session_energy`: its last reading in the session, or, for a
    charger that starts it again with each run of charging (a reading that
    drops after a pause, a reset), each run's last reading before its drop
    added to the last run's, so 4,000 Wh before a pause and 2,500 Wh after
    it are 6,500 Wh; else what its energy-from-power helper counted over
    it.
  - **Its figures** come from the home's balance ("Sun, battery and
    flows", above) in each step it charged, by 5-minute step where 5-minute
    rows exist, else by hour, each step weighted by what the charger
    counted in it: `solar_share`, with a solar part, the home's sun share in
    the step (the sun to the home, and the battery to the home by its mix's
    solar share, over home use); `avg_price` what the home paid per kWh in
    the step (the grid's at the import price, the battery's at its mix's
    cost, the sun's nothing, over home use), left out without a price;
    `cost` = `wh` × `avg_price` in the home's `currency`, however `wh` was
    counted; `co2_g`, with a device that gives the grid's carbon intensity
    (as `co2`), the CO₂ of what it charged in each step (the grid's share
    at the step's intensity, the battery's at its mix's), over the hours
    with an intensity: an hour it charged in with energy drawn and no
    intensity is left out and counted in `hours_missing`. A session whose
    steps were half the sun's and half drawn at 0.30 has a `solar_share` of
    0.5 and an `avg_price` of 0.15, so 6 kWh cost 0.9: the grid's half
    only. In a home with no grid part, `avg_price` is the import price and
    there is no `solar_share` or `co2_g`.
  - **Its car** (`vehicle`): when exactly one car of the home (a device
    with `vehicle`) had its `charging` at `charging` while the session
    charged and, for a car that gives its position, was in the home's own
    circle then, that car, given only to someone who may see it; left out
    when none or more than one was.
  - **Kept:** a session's row is written in `stats.db` when it starts,
    with no end (`energy_session`, keyed by home, the charger's part and
    the session's start), so its start outlives a restart, and its figures
    when it ends, so they outlive the 10 days of 5-minute rows; the
    running one's figures are worked out when asked. A session that ends
    while the core is not running ends at the last reading the core had
    before it stopped, once the readings after the core starts again show
    it ended. A session is worked out again with the days it falls in
    whenever they are made again (a tariff with a `valid_from` in the past,
    a change of roles, an hour's fix; [architecture.md,
    "Energy"](../architecture.md#energy)), so its figures and theirs
    agree. A flat's move-out deletes the sessions with its statistics
    ([Moving in and moving out](#moving-in-and-moving-out)), and a home's
    package carries those that ended with its history ([The
    package](#the-package)).
- **Solar against the forecast** (`solar_vs_forecast`, the value the
  home's Energy device gives and its alert "solar below forecast" reads):
  what the home's solar parts produced in the last 2 hours (their
  `exported`) ÷ what the forecast gave for those hours. Each solar forecast
  device of the home (`solar_forecast`) gives each hour's power by its
  hourly parts (the last power the part for that hour, `hour_1` onwards,
  gave before the hour began), and for any time no hourly part covers, by
  its `now` part's power through it; that power times the time of the
  2 hours it covers, the devices added, as each forecasts panels of its
  own. It is given once those hours' forecast is at least 0.5 kWh, so a
  dark morning says nothing, and since it reads the last 2 hours alone, a
  drop after a good morning shows at once. At 14:40, a forecast of 1.8,
  1.5 and 1.2 kW for the hours from 12:00, 13:00 and 14:00 gives
  1.8 × 20/60 + 1.5 + 1.2 × 40/60 = 2.9 kWh from 12:40, and 1.16 kWh
  produced is 0.4. The alert fires when it stays below 0.5 for an hour.
- **Found, not used** (`unassigned`, beside `unmetered`): the parts waiting
  for their question (`question`), the grid and home meters beside the
  home's own (`second_grid`, `second_home`), a second energy-from-power
  helper on one part (`second_helper`) and the parts a person excluded
  (`excluded`) are listed and counted nowhere.
- **Standing charges.** Each day of the period that has begun, the day
  that runs included, takes the standing charge of the electricity tariff
  in force that day: `day` its amount, `month` its amount over the days
  of the home's billing cycle that holds the day where the home has a
  billing day (`billing_day`, [Tariffs](#tariffs)), else over that
  calendar month's, `year` over that year's, so a whole cycle (or month)
  sums to exactly a monthly fee, and so does a bill of that cycle
  (`days_charged`, the days with one, and `fixed_cost`, their sum). With
  the 15th, the cycle of 15 November to 14 December takes a 12.00 fee
  whole, 0.40 a day, and the calendar month of December 0.40 × 14 + 12.00
  / 31 × 17. An `electricity_export` tariff's standing charge counts in
  `fixed_cost` with the import's, day by day alike. `cost` is the energy's
  cost and the standing charges together, less the credit for energy
  returned (`grid.credit`) when there is one, with the capacity fee (below)
  and the cost and standing charges of gas, water and heat added (below,
  "Gas and water", "Heat"), and in a flat its shares of the building's sun
  and common use ([Shared solar](#shared-solar)): the net total, which may
  be below zero. A UI
  shows the standing charges apart ("of which fixed charges"). Asked for
  one device, there are none.
- **The capacity fee** (`capacity`, `EnergyCapacity`, with a grid part,
  for someone who may see one, in the home's answer): when an electricity
  tariff in force on a day of the period that has begun has a
  `capacity_fee` ([Tariffs](#tariffs)), each local calendar month is billed
  `kw` × `per_kw` (per kW and month) for its peak of energy drawn: the
  grid's drawn energy as `grid.drawn_wh` counts it, several grid parts
  netted as it nets them ("Several grid parts", above).
  - **The peak** (`peaks`, the highest first, and `kw`): with
    `top3_hours_month`, the three highest of the month's days' highest
    hours, so two high hours of one day count once; `kw` is their mean, a
    day still missing counting 0, so it never falls as the month goes on.
    An hour's kWh is its kW, and it counts in the local day it starts in.
    With `top_quarter_hour_month`, the month's highest quarter hour, `kw`
    its kWh × 4: a quarter hour's energy is its three 5-minute steps';
    an hour with no 5-minute rows (brought in from a file) has no quarter
    hour. With `mean_12_monthly_peaks` (Flanders'), the mean of the highest
    quarter hours of the month and of each of the eleven months before it
    that has one, each raised to the tariff's `min_kw` first, `peaks`
    being those months' peaks, the highest first. `kw` is never below the
    tariff's `min_kw`. Only hours and quarter hours
    that have ended count. A closed day
    keeps in its stored day ([architecture.md,
    "Energy"](../architecture.md#energy)) its hours drawn as `grid.drawn_wh`
    counted them when it closed, netted by 5-minute step while its rows
    were there, and its highest quarter hour, so a closed month's peaks and
    fee never shift once those rows are pruned, a day made again later
    included. The month's peaks run to its end, or to now while it runs,
    whatever the period asked, and in `compare` to its `cut`; the `basis`
    is that of the newest tariff with a capacity fee in force in the month
    by then.
  - **The fee** is spread over the calendar month's days (a monthly
    standing charge is spread so without a billing day): each day of the period that has begun takes `kw` × the
    `per_kw` of the tariff in force that day ÷ the month's days, and a day
    under a tariff without a capacity fee takes none, so a whole month sums
    to `kw` × `per_kw`. `fee` is the period's share, each month's added for
    a period across months, and with `group=month` each month has its own
    (`capacity_fee`). While the month runs, `kw` can still rise, and with
    it each of its days' share. `basis`, `peaks` and `kw` are given for a
    period within one month (a day, a week inside it, the month); a longer
    one gives `fee` alone. November's 7.2, 6.9 and 6.6 kW on three days are
    6.9 kW; at 4.2 per kW and month the month is 28.98, and each of its 30
    days 0.966.
  - **Now:** an answer whose period holds now (never in `compare`) gives
    `projected` and `threshold_kw` for the running month, whatever else
    the period holds: a week that reaches into the month from the one
    before has them too. `projected` is the hour running now, with
    `top_quarter_hour_month` the quarter hour, projected to its end from
    what it drew so far and the grid's drawn power now (its live power
    above zero, 0 while it returns; with `phases_apart`, the phases' powers
    drawn, each above zero, added, as a meter that does not net counts, or
    the grid's while it has no phases): (its kWh so far + the power now ×
    the hours left) ÷ its hours. At 14:40, 3.1 kWh so far and 5.4 kW now
    give 3.1 + 5.4 × 20/60 = 4.9 kW. `threshold_kw` is what it must stay
    under not to raise `kw`: with `top3_hours_month`, the higher of the
    day's highest hour so far and the lowest of the three highest days'
    highest hours among the month's other days (0 while fewer than three
    other days count); with `top_quarter_hour_month`, the month's highest
    quarter hour so far.
  - **The alert before a new peak** (the home's Energy device's) compares
    `projected.kw` with `threshold_kw`, never with `kw` or the hours that
    have passed: at November's peaks, an hour projected at 6.8 kW is under
    the 6.9 kW billed, yet above the threshold of 6.6 kW, and would raise
    `kw` to (7.2 + 6.9 + 6.8) ÷ 3 = 6.97 kW.
- **Signs.** A part's own values keep the catalogue's rule, power
  positive into the part ([capabilities](capabilities.md#energy-gas-water-and-heat)):
  a home battery's power is above zero while it charges, an inverter's
  below zero while it produces. The home's streams in the energy answers
  are signed from the home's side instead: what feeds the home is above
  zero. The grid is above zero drawn and below zero returned, the sun above
  zero, a battery above zero discharging and below zero charging, the home's
  use above zero. This holds for the live topic's `grid`, `solar`,
  `battery`, `home`, `unknown_w` and `phases`, every stream of the power
  profile (below), and every stream of the balance. A charger's and a
  device's power in the live topic are their parts' own. Energies
  (`drawn_wh`, `returned_wh`, `charged_wh`, `discharged_wh` and the like)
  are amounts, never signed.
- **Gas and water** (`media`: `gas`, an `EnergyGas`, and `water`, an
  `EnergyWater`) are each a medium of their own, never added to
  electricity or to each other, each in the answer only while the home has
  a part of that role (`gas`, `water`) the person may see, so a UI shows a
  tab only for what the home has. Volumes, energies and flows are amounts,
  at least 0. Rooms, the ranked parts (`parts`), always on, the power
  profile and the CSV count electricity alone.
  - **Who sees what:** the gas and water parts the person may see. A
    medium's figures are the sum of its top-level parts they may see; a
    part they may not see is in no figure, as gas and water have no
    everything else, and a part below a parent they may not see counts as
    top-level for them. Asked for one device, `media` holds that device's
    gas and water parts, with no standing charges.
  - **Volumes** (`volume_l`): each part's `volume` counted in each hour by
    the rules for totals ([above](#history-and-statistics)), in litres (a
    meter's m³ are 1,000 L, [capabilities](capabilities.md#energy-gas-water-and-heat)).
  - **The tree** is the roles' ("Roles and the device tree", above): a
    part's parent is a part of the same role, so a hot water meter below
    the home's water meter is inside it and counted once. Only top-level
    parts add to the medium's figures; `parts` lists every part counted,
    the most volume first whatever its parent, and a UI nests them by
    `parent`. Every level's rest is its volume less its children's
    (`rest_l`), signed, never clamped; below zero with its reason, `timing`
    (within 2 % of the level or 10 L), else `meters_disagree`. The home's
    water meter of 740 L with a hot water meter of 260 L below it is 740 L,
    480 L of it the rest.
  - **Gas's energy** (`wh`), each hour of each part: its meter's own
    `energy` for the hour, where the part has that value (a meter that
    counts gas in kWh as well); else its volume in m³ × the calorific value
    (kWh per m³) of the gas tariff in force on the local day the hour
    starts in ([Tariffs](#tariffs)); else none. A tariff with 11.2 turns
    4,200 L into 4.2 m³ × 11.2 = 47.04 kWh; from a tariff valid from the
    15th with 11.4, the 15th's hours take 11.4 and the 14th's 11.2. A
    tariff without a calorific value has none, whatever the tariff before
    it had. `wh_source` says how the energy is known: `meter`, every energy
    given is the meter's own; `calorific_value`, at least one came through
    the calorific value; `none`, no hour with gas has an energy, and `wh`
    is left out (left out too when no hour had gas). An hour with gas (a
    volume above 0) and no energy counts in `hours_without_wh`, an hour
    once however many parts have it, and is left out of `wh`, the cost and
    the CO₂, so a UI shows the volume then.
  - **Costs:** gas's energy each hour at the gas price in force that hour,
    per kWh as metered after the calorific value, and water's volume each
    hour in m³ at the water price, each priced by its medium's tariffs as
    electricity's hours are ("The price", above); the hours before a
    medium's first tariff cost nothing, and a medium the home has no tariff
    for (its own or the default) has no `cost` and no `fixed_cost`. A gas
    price in force in an hour with gas and no energy (the meter counts only
    volume and that day's tariff has no calorific value) leaves that hour
    out of `cost` and gives `cost_missing: calorific_value`, so a UI asks
    for the calorific value. `fixed_cost` is the medium's standing charges,
    each day of the period that has begun at the medium's tariff in force
    that day, counted as electricity's are ("Standing charges", above).
    The net total `cost` adds each medium's `cost` and `fixed_cost`;
    `energy_cost`, `fixed_cost`, `days_charged` and the costs of `days` and
    `months` stay electricity's. A week to Wednesday 14:05 with
    electricity's 0.588 and three days of 0.35, gas's 12.32 and three days
    of 0.4, and water's 1.554 and three days of 0.2 costs 17.312.
  - **Days, months and hours:** each medium has its own (`days`, `months`,
    `hours` inside `media.gas` and `media.water`), counted as the answer's
    are: `days` each day of the period that has begun, empty with
    `group=month`, whose `months` stand in its place and carry each month's
    `fixed_cost`; `hours` each hour that has begun, for a period of at most
    48 hours. Each holds its `volume_l`, gas's `wh` as the period's is
    counted (left out when it had gas and none of it had an energy) and its
    cost without the standing charges.
  - **Gas's CO₂** (`co2_g`): its energy × 184.42 g of CO₂ equivalent per
    kWh, the UK government's greenhouse gas conversion factor for natural
    gas (100 % mineral blend) per kWh on a gross calorific value, as gas
    bills count kWh: 0.18442 kg CO₂e ("Conversion factors 2026: full set",
    Fuels,
    https://www.gov.uk/government/publications/greenhouse-gas-reporting-conversion-factors-2026,
    read on 28 November 2026). 112 kWh are 20,655.04 g. It is never added
    to electricity's `co2`.
  - **Flags** (`flags`): as the answer's, over the medium's top-level parts.
  - **A part's flow now:** its `flow` reading, when it has one read within
    the last 2 minutes, else 0; for a part without `flow`, while it runs
    (below), its last volume reading's rise over the one before, divided
    by the minutes between them, else 0. The live topic's `gas` and `water`
    add the flows of the top-level parts the person may see, by this rule
    and not by the 60 s of `stale`.
  - **Water running** (`media.water.running` while the period runs, never
    in `compare`; the live topic's `water`): a moment of flow is a water
    part's `flow` reading above 0, or a `volume` reading above the one
    before it. A part runs from a moment of flow that comes more than
    2 minutes after the one before it, or with none before it (its
    `since`), and goes on while each
    next one comes within 2 minutes: a pause of more than 2 minutes, with
    `flow` readings of 0, a volume that holds or no reading at all, ends
    the run; a pause of up to 2 minutes does not, and while it lasts the
    part still runs with its flow now 0. The home's water runs while one of
    its top-level water parts the person may see runs: `since` is the
    earliest `since` of those running, `minutes` the whole minutes from it
    to now, `flow_l_min` their flows now added. A shower from 14:01 is
    running at 14:05 for 4 minutes; one that stops at 14:10 ends at 14:12,
    and a tap opened at 14:13 starts a new run. A meter that reports its
    volume less often than every 2 minutes and has no `flow` never runs.
    `minutes` is what an alert on water running reads.
- **Heat** (`media.heat`, an `EnergyHeat`) is a medium of its own: the
  heat the home took (district heating, a shared boiler) or its heat pump
  gave, each heat part's `heat_meter` `energy` counted in each hour by the
  rules for totals, in Wh. It is never added to electricity: it is in no
  `measured_wh`, `home`, rest, flow, ratio or other figure of electricity,
  and the electricity a heat pump draws counts as electricity, by its
  meter's role. It is in the answer only while the home has a heat part
  (role `heat`) the person may see; who sees what, the tree (each level's
  `rest_wh`, signed, `timing` within 2 % of the level or 10 Wh, else
  `meters_disagree`), days, months and hours, flags and one device's answer
  are as gas's (above), in Wh in place of litres.
  - **Its cost:** each hour's heat in kWh at the heat price in force that
    hour, priced as electricity's hours are, and the heat tariffs' standing
    charges in its `fixed_cost`, both in the net total `cost`; a home
    without a heat tariff has neither. The heat a heat pump made (a part
    paired with its electricity, below) is not priced here: what it cost is
    its electricity's. District heating at 0.12 per kWh with 15 a month
    makes a November day of 64 kWh cost 7.68, with 0.5 of standing charge.
  - **The electricity that made it:** a heat part is paired with the
    electricity of the heat pump that made its heat. A device of kind
    `heat_pump` pairs its own heat parts with its own parts that count
    electricity (an `energy_meter`, or a part an energy-from-power helper
    counts) by itself, each medium on a part of its own
    ([capabilities](capabilities.md#energy-gas-water-and-heat)). A heat
    meter of its own, a device apart, is paired by its heat part's
    `made_by` (`PartEnergy.made_by`, `{device, part}`): the part that
    counts the electricity, a part of the home with an electricity role
    (`grid`, `solar`, `battery`, `charger`, `consumer` or `home`), set with
    `PATCH /devices/{id}` by someone who may configure the home, on a part
    whose role is `heat` only (`invalid` otherwise, so a change that takes
    the role away takes it too); it wins over a heat pump's own pairing,
    and `GET /energy/roles` shows it. The heat parts paired with the same
    electricity are one heat pump, whose electricity is what its parts
    took in (`imported`). A pairing follows replacements of either part
    ("Replacing a meter", above), through the chain of swaps, by hour, as
    a `parent` does: from a swap's hour, a heat part paired with the old
    electricity part is paired with the new one, and a heat part that
    replaced another is paired as the one it replaced was, unless it has a
    `made_by` of its own.
  - **COP** (`cop`, the coefficient of performance): a day's is the heat
    its heat pumps gave ÷ the electricity that made it, over the heat
    pumps with both that day: 32 kWh of heat from 10 kWh is 3.2. A heat
    pump whose heat or electricity counted nothing that day (no figure, or
    0) is left out of it, and a day with none left has no `cop`. A month's
    and the period's `cop` is the heat ÷ the electricity of each heat
    pump's days with both, added (`cop_wh` ÷ `cop_electricity_wh`, both
    given beside it so a tab's figures agree), so a day with its
    electricity missing never raises it; `electricity_wh` is all the heat
    pumps' electricity of the day, the month or the period. Three days of
    32 kWh from 10 kWh, 30 kWh from 10 kWh and 28 kWh with no electricity
    counted are 90 kWh of heat, and a `cop` of 62 ÷ 20 = 3.1. Hours have no
    `cop` and no `electricity_wh`: a heat meter that counts whole kWh is
    too coarse for an hour. `electricity_wh`, `cop` and the figures beside
    it count only the heat pumps whose heat and electricity parts the
    person may both see.
- **Power profile:** `GET /energy/profile` answers the home's power over
  one local day in 5-minute slots (`EnergyProfile`): `day` (`YYYY-MM-DD`
  of the home's time zone, today when left out; a later day is `invalid`
  at `/day`), its `start` and `end`, `slot_minutes` (5), `slots` (288, or
  276 and 300 on the days the clocks change), `streams`, and `as_of`, the
  instant the figures run to (now for today, `end` for a day before). Each
  stream is an array of `slots` mean powers in watts, signed from the
  home's side ("Signs", above), slot by slot from `start`, null where
  nothing it adds has a figure (after `as_of`, before the first
  statistics):
  - `grid`: + drawn from the grid, − returned to it;
  - `solar`: what the sun gave, at least 0;
  - `battery`: + discharged from the home battery, − charged into it;
  - `home`: the home's measured use, by its roles as `GET /energy`'s
    `home` counts it (by the balance with a grid part, the home part's count
    without one), else the measured top-level parts' together;
  - `estimated`: the estimated parts' power, each hour's estimate spread
    evenly over its 12 slots. It is inside `home`, so a chart draws it as a
    share of `home`, never on top of it.

  A stream the home has no part for is left out: `grid` needs a grid
  part, `solar` a solar part, `battery` a battery part ([roles](#energy)).
  `grid` is the grid parts' signed power added, in every home:
  `phases_apart` changes only the energies drawn and returned.
  Every day since the home's first
  statistics is kept, after its 5-minute rows are gone: a closed day's
  profile is stored with the day ([architecture.md,
  "Energy"](../architecture.md#energy)). Who sees what: every stream to
  someone who may see a grid part; in a home without one, `home` to
  someone who may see its home part, else only to someone who may see
  every part it adds, `solar` and `battery` to someone who may see the
  solar or battery part, and
  `estimated` to someone who may see every estimated part. A stream the
  person may not have is left out, never `403`: someone who may see none
  gets `streams` empty.
- **The morning's forecast** (`include=forecast`, `forecast`,
  `EnergyForecast`): what the home's solar forecast devices (capability
  `solar_forecast`, such as the online module's
  [Forecast.Solar](../modules/online.md#the-solar-forecast-forecastsolar))
  expected the sun to give on the period's day, so that the power profile
  and the day's bars set it against what the sun gave. Each day from 06:00
  in the home's time zone until 12:00, the core reads each such device of
  the home once, at the first moment it has a fresh forecast for the day
  (06:00 itself while the core runs then): the power expected in each of
  its `hour_N` parts whose `starts` falls in that day, times the hour, and
  its `today` part's `energy`. Every such hour is kept: the hours ahead of
  that moment, and the hour then running while a part still names it (at
  06:00, the hour that began at 06:00); an hour gone by has none. A device
  read is not read again that day, and a device added later in the
  morning is read when its forecast comes. `taken` is the first device's
  moment, `devices` the devices added up, `hours` each hour covered by its
  start (a day has 23, 24 or 25 hours as the clocks go), each holding what
  the devices whose reading covered it said for it (east read at 06:00,
  west at 09:00: 07:00 to 09:00 hold east's alone), and `wh` the day's
  total, each device's whole day added (a device without `today`'s energy
  adds its hours), so it may be more than `hours` add up to. With none
  there is `missing` alone: `no_device` (the home has no solar forecast
  device the person may see; with a solar part, none at all), `not_taken` (the
  core did not read one that morning: it did not run from 06:00 to 12:00,
  or no device had a fresh forecast then) or `not_yet` (today before it is
  read, until 12:00; a day to come). It is asked for a period of one local day
  (`period=day`, or `from` and `to` within one day); with a longer one
  `include=forecast` is refused (`400 bad_request`, naming it). It is the
  home's whatever `device` names. Who sees it: the forecast goes with the
  sun's figures ("Who sees what", below). In a home with a solar part,
  someone who may see a grid part, or in a home with no grid part someone
  who may see a solar part, gets the home's whole forecast, `devices`
  naming those they may see. In a home with no solar part, each person
  gets the sum of the forecast devices they may see, and `no_device` when
  they may see none; a device no longer in the home counts, and is named,
  for someone who may configure the home alone. Anyone else gets no
  `forecast`. Limits: `devices` 16, `hours` 25. Kept
  for ever in `home.db` ([architecture.md, "Inside
  `home.db`"](../architecture.md#inside-homedb)), a few hundred bytes a
  day, it goes with the home in a backup; a home's package does not carry
  it, a flat's move-out leaves it with the flat, a restore of one home
  leaves it as it is, as history, and a home removed takes it with it.
- **All hours as CSV:** `GET /energy/export` gives a period's hours as a
  file for a spreadsheet, a row for each counted part and hour with
  energy: the parts and hours `GET /energy` counts for the same `period`
  (with `billing`), `at`, `from` and `to` (at most 400 days) and `device`.
  It is `text/csv; charset=utf-8` by RFC 4180 (fields separated by commas,
  lines ending in CRLF, a field with a comma, a quote or a line end in
  double quotes). A reader that takes nothing of it for 30 s gets no more,
  and the transfer breaks off. It has a header row, then the hours oldest first, each hour's
  parts by device and part id, in these columns:

  | Column | What |
  |---|---|
  | `start` | the hour's start in the home's local time with its offset, ISO 8601 (`2026-11-28T14:00:00+01:00`; the hour that comes twice when the clocks go back, once with each offset) |
  | `device`, `device_name`, `part` | the part counted: its device's id and name, and the part's id |
  | `estimated` | `true` for an estimate, `false` for what a meter counted |
  | `wh` | its energy in the hour, to 0.1 Wh |
  | `cost`, `price`, `currency` | its cost as `GET /energy` gives it, at what the home paid (to 4 decimals), the hour's import price per kWh (to 5) and their currency; empty without a price |
  | `flags` | the hour's statistics flags (`StatisticFlag`), words separated by spaces; empty for none |

  Numbers have a point for decimals. The running hour has what it counted
  so far. Each row is the part's own count, before netting. The grid and
  home parts' rows are there too, for someone who may see them, the energy
  each drew (`wh`): the rows of several grid parts need not add up to
  `grid.drawn_wh`, returned energy, the credit and the balance are `GET
  /energy`'s, and the other parts are shares of the home's use, so a sum
  of every row counts the home twice. With solar or a battery `wh` ×
  `price` may differ from `cost`, which is at what the home paid. Who sees
  what as in `GET /energy`: a part the person may not see, or one it does
  not name to them (in a room given to someone else), has no rows, and
  someone who may see none gets the header row alone. `Content-Disposition: attachment` names the file
  after the home and the period's first and last local days,
  `<home>-energy-2026-11-01-2026-11-30.csv` (one day:
  `<home>-energy-2026-11-28.csv`), `<home>` the home's name in lower-case
  letters, digits and underscores, as `GET /export` names its file. The
  file is streamed as it is read, a month of hourly rows at a time off the
  database thread, never held whole, so a year's file costs the hub no
  more memory than a year's `GET /energy`. An error before the first row is answered as JSON, as any
  call's is; one after it breaks the transfer off, so the file ends short
  and is seen as incomplete.
- **Each hour** (`hours`): a period of at most 48 hours has each of its
  hours that has begun, by the hour's start, as the days are counted: the
  home screen's energy card asks for the last 24.
- **What to add** (`include`): what the answer adds, separated by commas;
  a value not named here, or a list longer than 200 characters, is refused
  (`400 bad_request`, `field` `/include`, naming it). `rooms` adds energy
  per room; `forecast` the morning's solar forecast (above), only for a
  period of one local day.
- **Rooms** (`include=rooms`, `rooms`, each an `EnergyRoom`): each place of
  the home that holds a counted part with energy in the period, directly or
  in a place inside it, with its measured and estimated energy and its
  cost: the sum of those parts' figures, the same hours at the same prices,
  so a room and its parts always agree, and a floor holds its rooms. A
  part is in its device's place; an energy-from-power helper with no room
  of its own is in the room of the part it counts. The row whose `place` is
  null holds the parts whose device is in no room (without a place, or in
  the whole home). `parent` is the place it is in, null for a place right
  in the home; the rooms come the most costly first (the most energy first
  without a price), a place before the places inside it when they are
  equal, and a UI nests them by `parent`. Each names its parts (`parts`,
  with `counts` for a helper), ordered as the answer's. The grid and home
  parts are in no room. A room's own rest and its change against usual are
  not given yet.
  - **Who sees which:** a part the person may not see is in no room, and a
    room that holds no other part is not listed: with a grid or home part
    its energy is in everything else (`rest`) without a name, and without
    one it is not counted for that person at all. The parts of a room given to one
    person (below) are named only to that person and to administrators;
    anyone else who may see them gets them in the room's totals only,
    counted in `hidden_parts`, in the places inside the room and the places
    above it too: a floor that holds a child's room does not name that
    child's devices to a sibling. Guests see the rooms they are given, as
    their rights for the devices give them.
- **Always on** (`GET /energy/always-on`, `EnergyAlwaysOn`): what the home
  draws all the time, worked out when asked over a window of the 7 days of
  the home's time zone before the day that holds `at` (now when left out;
  an instant after now is now): closed days only, a day the clocks change
  one day, and the days there are when there are fewer (`days`).
  - **From the home's meter** (`source: meter`): its home part (role
    `home`), or, in a home with no solar and no battery part and no part
    waiting for a solar or battery question, its grid parts together
    (their drawn energy is then the home's use; with solar or a battery the
    grid meter's lows are not the home's), when the person may see them
    (the grid parts: someone who may see a grid part) and they have a
    figure in the window; otherwise
    from the parts the person may see. A
    meter whose part measures power (`method: power`) gives, for each day,
    the lowest 5-minute mean of its power, passing over a mean at or below
    0 W (a power cut, energy returned to the grid) and a row with any flag,
    and its figure is the median of its days' lows. A meter of energy only,
    or one whose power gives no figure in the window (`method:
    quiet_hours`), gives, for each night (the one whose morning
    is a day of the window), the three whole consecutive hours inside the
    window with the least energy that start from 22:00 to 04:00 local (so
    they end by 07:00), an hour with a flag or with no row breaking a run,
    and a run of 0 Wh passed over (a home battery that covered the night);
    their energy over 3 h is that night's figure, and the median of the
    nights' is the meter's (a meter counting in 0.01 kWh steps gives 120 W
    steps over 5 minutes, and 3 W over three hours). It is all measured,
    and `rest_watts` is it less the parts named: what no device explains,
    below zero when the parts say more, never clamped.
  - **From the parts** (`source: parts`): the sum of every visible part's
    own figure, measured and estimated apart (`measured_watts`,
    `estimated_watts`).
  - **A part's own figure:** a part `/energy` counts as a meter (an energy
    meter, a charger's energy charged) or, on a device with none, a part
    that measures power: by power as above (`how: power`), except that a
    mean of 0 W counts (a device that draws nothing while off) and only a
    mean below 0 W is passed over; a part of energy only by quiet hours
    (`how: quiet_hours`); an estimate's power when off (`how: off_watts`);
    a constant estimate's or a load helper's watts (`how: constant`). The
    grid and home parts, the parts beside a device's meter that only
    measure power (a meter's phases) and a home battery have none, nor has
    an estimate by the time on with no power when off. Where 5-minute rows
    are no longer kept (a window more than 10 days back), the hourly means
    stand for them.
  - **What it names** (`parts`): the largest figures above 0 W, at most 10,
    the largest first, only of devices the person may see, and not those in
    a room given to someone else (below), unless the person administers the
    home: those are counted in `hidden_parts`, their watts stay in every
    total, and with a meter they are not in `rest_watts`, which is the same
    for whoever asks.
  - **A year** (`year_wh`) is `watts` over 8,760 hours; with the home's
    price, `year_cost` is it at `price`, the mean over the window's hours
    of the price `/energy` takes for each hour (the hourly price device's
    in the home's currency, else the home's fixed price), in `currency`.
  - `watts` is null when nothing is known, `days` then 0; with `parts`,
    `days` is the most days any measured part's figure rests on, 0 when
    every figure is an estimate.
- **Usual:** what the home usually uses by a moment of a day, worked out
  when asked from the figures `GET /energy` gives the same person, so it
  is theirs: the devices they may see.
  - **A day's usual up to a moment:** for a local day and a local clock
    time on it (the end of the day for a day that has ended), the days it
    rests on are the same weekday in each of the 6 weeks before. A day is
    left out when the home spent at least half of its time from midnight to
    that clock time in Holiday or Away mode (by the record of the home's
    modes, kept 400 days; a moment before the record began counts as
    neither), and when it has no data: no part counted for the person (one
    they may see) has an hourly row in it, a meter's sums or an estimate's
    time on, so a plug that stood idle at 0 Wh keeps its day, and a day the
    hub was off is left out (a constant estimate and a load helper have no
    rows and never make a day count). The usual is the
    median of the days' figures from their midnight to the same local clock
    time, the hour that holds it counted pro rata (at 14:20, a third of that
    hour's energy and cost); with fewer than 2 days it is not known. The
    same clock time holds across a clock change: on the day the clocks go
    forward 14:20 is an hour fewer after midnight than on the days before
    it, and the days it rests on meet it at 14:20 all the same; a clock time
    that does not exist that day takes the first after it (02:30 the night
    the clocks go from 02:00 to 03:00: 03:00), one that comes twice its
    first.
  - **The figures:** the energy (measured and estimated together; of the
    median day, by energy, its measured and estimated apart, the two middle
    days' mean with an even number) and the energy's cost, the median of the
    days' costs, without the standing charges, which are the same every
    day. Each part's usual, for the reason (below), is the median of its
    energy by the whole hours up to the hour that holds the clock time, 0 Wh
    on a day it counted nothing.
  - **A period's usual** is the sum of the usuals of its days that have
    begun, today's up to now, over at most its first 31 days, and not known
    while any of them is not; its cost is not known when a day with energy
    has no cost while others have one.
- **The headline** (`GET /energy/headline`, `EnergyHeadline`): today so far
  in the home's time zone (`day`, its local midnight; `weekday`, 1 Monday to
  7 Sunday; `until`, now) against the usual up to now, for a sentence and
  three figures: "EUR 2.10 so far today, less than a usual Thursday by this
  time."
  - **Today:** `measured_wh`, `estimated_wh` and, with a price, `cost` (the
    energy's, without the standing charges) and `currency`, as `GET
    /energy` counts them from midnight to now.
  - **The usual** (`usual`: `measured_wh`, `estimated_wh`, `cost` with a
    price, and `days`, how many days it rests on), or null while it is not
    known, with `known_from`: the local date from which it will be, counting
    today and the same weekday of each coming week as days it will rest on,
    the date of the second such day still within the 6 weeks before, plus 7
    days (a week from today with one day now, two weeks with none or with
    one from six weeks ago, which will have dropped out). When the person
    sees no part with hourly rows (a meter, an estimate by its time on),
    nothing is compared and `known_from` is left out.
  - **The change** (`change`, with a usual): `energy` and, with a price,
    `cost`, each today's against the usual's as a share of it (-0.12 for
    12 % less), null when the usual's is 0 (the cost's also when it is below
    0, at negative prices); `direction` is `about` within 5 % either way,
    else `less` or `more`, by the cost when it has a share, else by the
    energy (with neither, `about` while today's energy is 0 too, else
    `more`).
  - **The reason** (`reason`, with `more` only): the part whose energy today
    is the most above its own usual, when that is at least 100 Wh and at
    least a quarter of the home's (today's energy less the usual's), with
    `more_wh` and, with a price, `more_cost`. Only a part `GET /energy`
    names to the person in `parts` (never one in a room given to someone
    else, never an unseen part in everything else), and never one that
    heats, cools or makes hot water: of the kinds `heat_pump`, `thermostat`,
    `radiator_valve`, `air_conditioner`, `water_heater` and `heat_meter`, or
    with the capability `thermostat`, nor an energy-from-power helper
    counting such a part, as a cold week is no one's fault.
  - **An alert** (`alert`): an energy alert active now that reached the
    person ([below](#the-energy-device-and-ready-made-alerts)), the oldest
    when there are several, takes the sentence's place ("The Iron has been
    left on since 14:05."); left out when there is none.
  - **The third figure** (`third`, by `kind`): `always_on`, the home's
    always-on power as `GET /energy/always-on` gives it now (`watts`, and
    `estimated` when some of it is), beside the same figure asked a week
    before (`before`, asked at `at`, the same local clock time a week
    before) and its `change` as a share of it. `before` is given only when
    it comes from the same source (and method) as `watts` and rests on at
    least 5 days of the same kind of rows: for a power figure 5-minute
    rows, which are kept 10 days, so the hourly means that stand for older
    ones never make a week before; for quiet hours, nights of hourly rows;
    from the parts, each measured part's own. A figure of estimates alone
    rests on none. Otherwise `before` and `change` are null. The two are
    worked out once a local day for each person and kept in memory until
    the next. In a home with solar the sun's share of today takes its
    place, with a `kind` of its own; a client that does not know a kind
    shows no third figure.
- **Who sees what:** the devices of the request's home the person may see;
  the totals of the parts add only those. The home's figures (`grid`,
  `home`, `rest`, `solar`, `battery`, `chargers`, `flows`, `ratios`, `co2`,
  `capacity`; in the live topic the grid, its `phases` with their load,
  the sun, the battery, the home, `unknown_w`, and today's figures) go to
  anyone who may see a grid
  part, whether or not they may see every device: the devices they may not
  see fall into the rest, without a name, and so does the own energy of a
  parent part they may not see, whose children count as top-level for
  them. The home part's own figures (`home.meter`, `disagree_wh`) go only
  to someone who may see the home part. Gas, water and heat go by their
  own parts (above, "Gas and water", "Heat"). In a home with no grid part, the
  home's figures (and in the live topic `unknown_w`) go to anyone who may
  see its home part, the sun (`solar`; in the live topic the sun) to anyone
  who may see a solar part, and the battery (`battery`; in the live topic
  the battery) to anyone who may see a battery part, each the sum of the
  parts they may see; the live topic's `today`, worked out for the whole
  home, gives each figure only to someone who may see every part it is made
  of (below, "Live"). A device of another home (shown
  through Multihome, or shared by a building's common areas) is that
  home's.
  - **A room given to one person** is a place named in the own rights of
    exactly one person who lives in the home, and in no group's, as a
    child's own room is given on their page; visitors given it as well (the
    cleaner, a friend staying the night) leave it that person's, and a room
    given to visitors alone, or to two people who live here, is no one's
    own. Its parts, and those of the places inside it, are named only to
    that person and to administrators: anyone else gets them in every total
    (`measured_wh`, `estimated_wh`, `energy_cost`, `days`, `hours`), not in
    `parts`, and the answer counts them in `hidden_parts`. With a grid or
    home part they are shares of the home's use, so they are not in
    `rest`. An energy-from-power helper names the device it counts
    (`counts`), so it is not named either when its own room or the room
    of that device is given to someone else. Asked for one device
    (`device`), its parts are named.
- **Live** (the topic `energy` of the event connection, `EnergyLive`): the
  home's power now, as its state when subscribed and then the whole object
  again on each change of what the person gets, each person getting only
  what they may see, by the rule above. A home's changes go at most once a
  second: the first after a quiet second at once, later ones once at the
  end of that second with everything that came meanwhile, so a reading is
  on the page within a second. Power is in watts, signed as "Signs"
  (above) says: `grid`, `solar`, `battery`, `home`, `unknown_w` and
  `phases` from the home's side (drawn from the grid, the sun and a
  battery discharging above zero, a battery charging and what is returned
  below), each charger's and each device's power as its part's own,
  positive into the part. `grid` is the grid parts together, with
  `low_carbon` (`EnergyLowCarbonNow`) the grid's low-carbon share now:
  the fossil-free share of its device (as the period's share takes its
  device) while it is fresh, else the renewable one, null when neither is
  known (a stale share is not known), never 0; `battery` the
  batteries, with their level, weighted by their capacities (one a
  person typed before the device's) where each has one, else their mean;
  `chargers` each charger part; `home` the
  home's use now, whenever the grid is given or the home has a home part;
  `devices` the 20 parts drawing the most now, each measured or
  estimated; `measured_w` and `estimated_w` what the top-level consumers
  and chargers draw; `unknown_w` home use less those (it may be below
  zero); `phases` the grid's phases, each with its power and, where
  measured, its current and voltage, and its load against the main fuse
  ("Phases and the main fuse", above); `today` the day's totals so far
  (drawn, returned, produced, charged, discharged, home use, the cost),
  as `GET /energy` gives them for the day: worked out when the topic is
  first held for the home, again every 5 minutes while it is held and at
  the home's local midnight, its `at` saying when, and left out until the
  first is worked out and from that midnight until the new day's is; in a
  home with no grid part, since they are the whole home's, each only to
  someone who may see every part it is made of: `produced_wh` every solar
  part, `charged_wh` and `discharged_wh` every battery part, `home_wh` and
  `cost` every part of the home's electricity, a home part among them;
  `questions` the number of questions waiting, `replaced` included, for
  someone who may configure the home; `water` (the flow now, and while
  water runs its `minutes` and `since`) and `gas` (the flow now), in
  litres a minute, for someone who may see a part of that role (above, "Gas
  and water"). A role part, or a part in `devices` or `chargers`, that no
  reading reached for 60 s is `stale: true` and keeps its last value, and
  that change is sent as it turns stale; an estimate is never stale; gas and
  water keep their own 2-minute rule. A water or gas part new to the topic
  (after a restart, a device added) starts with no run: its first moment
  of flow starts one. A reading stamped before the one held for its part
  is not taken, and a volume that rose faster than 200 L/min, the limit of
  a total in litres (`too_fast`), is no moment of flow and no flow (a
  meter replaced, two readings a moment apart).
- **Correcting an hour** (`/energy/fixes`): a person who may configure a
  device corrects one written hour of a part with `energy_meter` (an hour
  with no row, or not a whole hour, is `invalid` at `/start`; a part
  without a meter, an estimate's, `invalid` at `/part`) with `POST
  /energy/fixes` (`EnergyFixInput`): `wrong` keeps its energy and marks
  it wrong, so a bill check and the page name it; `zero` makes its energy
  0; `spread` spreads its energy evenly over `spread_from` to `spread_to`
  (whole hours, at most 7 days, holding it and at least one more): the
  hour keeps only its share, each other hour its own energy with the
  share added, an hour with no row its share. Every hour it changes must
  be one the history will not write again: the running hour, one waiting
  for the history's next write (every 2 minutes), and after a start the
  hour a meter that has not reported since goes on from are `409
  conflict` with the reason, as are an hour another fix holds (undo that
  one first) and a home's 501st fix. The answer (`EnergyFix`, `201`) has
  its `id`, the input, each hour it changed with `wh_before` and
  `wh_after`, `by` and `at`. Every changed hour is written so in the
  hourly statistics, flagged `corrected`, and its costs follow (the day
  documents are made again from its first day), so every reader sees one
  figure (`GET /energy`'s `flags` count `corrected` hours as they count
  the others; history's points and `GET /energy/export`'s rows carry the
  flag); the history never writes over a corrected hour, and an hour
  reads "corrected on 3 Dec by Amy" from its fix. The InfluxDB export
  writes an hour as it reads it: a fix reaches it for the hours it reads
  after the fix, not those it wrote before. `GET /energy/fixes?device=`
  (with `part`, `from`, `to`) lists the fixes newest first for whoever
  may see the device; `DELETE /energy/fixes/{id}` (`configure` for the
  device; for a device the home no longer has, for the home) undoes one:
  its hours as they were kept in it, to the bit, the flag gone, an hour
  that had no row taken out again. Recorded as `energy_fix.added` and
  `energy_fix.removed` (no versions). Fixes travel in the home's package
  (`energy_fix` lines, their hours' `stat` lines with their flags) and
  go with a flat's move-out, as bills do.
- **Checking a bill** (`/energy/bills`): a person who may configure the
  home types a bill as the supplier printed it (`EnergyBillInput`): its
  `medium` (`electricity`; `gas`, `water` and `heat` are in the contract and
  refused as `invalid`: checking such a bill is not built), `from`
  and `to` (local dates of the home, both included, `to` not after today,
  at most 400 days), its `amount` (the total in the home's currency, VAT
  included, below zero for a credit) and, when the bill says them,
  `energy_kwh` and `fixed` (its standing charges), and a `note` (200
  characters). `GET /energy/bills` lists them newest `to` first
  (`?medium=`), each with its `check`, worked out when asked from the
  same answer `GET /energy` gives for the bill's first day's midnight to
  the midnight after its last (in whole hours, as `from` and `to` are),
  so it follows a tariff or an hour's fix made later: HomeSM's `wh`,
  `energy_cost`, `fixed_cost` and `cost`; the `difference` (the bill's
  `amount` less `cost`, and its share of `amount` in %; with `energy_kwh`
  the energy's, with `fixed` the standing charges'); and what may explain
  it, each only when not zero: `fixed_price_hours`, the statistics
  `flags`, `estimated_wh`, `days_without_data` (days with no counted
  energy, those before the home's first statistics among them) and
  `days_without_tariff` (days before the home's first electricity
  tariff). A bill is the whole home's: it is seen by someone who may see
  the home's whole figures (the whole-home meter's part; in a home without
  one, an administrator or someone who may see every part counted),
  `403` for anyone else, and entered and removed (`DELETE
  /energy/bills/{id}`) by someone of those who may configure the home. At
  most 500 a home (`409 conflict` past it). Recorded as
  `energy_bill.added` and `energy_bill.removed` (no versions). Bills
  travel in the home's package (`energy_bill` lines; one `POST` would
  refuse, but for the day it ends on, is skipped and counted when the
  home is brought in) and go with a flat's move-out and a home removed or
  moved away, as its tariffs do.
- **Limits:** a chosen period of at most 400 days, a compared one 401;
  `days` at most 400 entries (401 in `compare`), `months` 15, `hours` 48
  (49 in `compare`); `parts`, `unmetered` and `unassigned` at most 500
  each, `grid.parts`, `solar.parts` and `battery.parts` 500, `chargers`
  50, `flows` 12, `capacity.peaks` 12; `rooms` 500, each with at most 500
  `parts`, the parts past them counted in its `hidden_parts`; each medium's
  `days` 400, `months` 15, `hours` 48 and `parts` 500.
  `GET /energy/roles`: `parts` and `unassigned` at most 500, `questions`
  100, each covering at most 64 `parts`, `fits` and `declined` 9 each. The
  live topic: `devices` 20, `chargers` 50, `phases` 3. `GET
  /energy/sessions`: 200 sessions a page, over at most 400 days. A tree at
  most 8 levels deep.

### Tariffs

What each medium costs a home (`EnergyTariffs`), with which `GET /energy`
prices its hours and charges its days.

- **Reading them:** `GET /energy/tariffs`, for any person of the home who
  may see its energy: one with a right to the home, or a guest whose
  rooms hold a device `GET /energy` counts for them (`403` otherwise). It
  gives the home's `currency` (ISO 4217, of every price and charge), `own`
  and `media`, an object keyed by medium (`electricity`,
  `electricity_export`, `gas`, `water`, `heat`), each with its `tariffs`
  ordered by `valid_from` and its `billing_day` (1 to 31, the day of the
  month its bills start; left out, the 1st).
- **Whose they are:** a home's own when it has them; otherwise the
  installation's default, the first home's (`own` false), as a home's time
  zone falls back to the installation's ([A home's time zone and
  location](#a-homes-time-zone-and-location)). The first home's are always
  its own once set; before any is set there are none, `currency` is left
  out and nothing costs anything. A new home and a new flat start on the
  default.
- **A tariff** (`EnergyTariff`): `valid_from`, a local day `YYYY-MM-DD` of
  the home's time zone, or null for from the start (at most one per
  medium, and the first); it holds from that day until the next tariff's.
  Its `price` is one of (by `kind`):
  - `fixed` `{per_unit}`;
  - `time_of_use` `{bands, holidays_as_weekend}`: each band has `days`
    (`weekdays`, Monday to Friday; `weekend`, Saturday and Sunday;
    `every_day`), `from` and `to` on quarter hours and `per_unit`. A band
    whose `to` is before its `from` runs across midnight (`22:00` to
    `06:00`: from 22:00 to midnight and from midnight to 06:00 of each day
    of its kind), and `24:00` is midnight at the day's end. Each of a
    weekday's and a weekend day's 96 quarter hours must be in exactly one
    band. With `holidays_as_weekend` a public holiday of the home's holiday
    area ([Workdays and holidays](#workdays-and-holidays), a whole day off
    there) takes the weekend bands; without a holiday area, no day is a
    holiday. An hour is priced at the mean of its four quarter hours, each
    by its own local time and day, so a day of 23 or 25 hours, a time zone
    of half hours (India's +05:30) and a band at 06:30 need nothing more;
  - `device` `{device, factor, surcharge, vat, fallback}`: the hourly
    price ([the price](#energy)) of a device of the installation, of any
    of its homes (prices are the grid's, so the default and a building's
    flats read the device where it is), × `factor` (1 when left out) +
    `surcharge` (per unit, 0 when left out), × (1 + `vat` ÷ 100) (`vat` in
    %, 0 when left out); `fallback`, required, prices the hours the device
    gave none, so no hour goes unpriced. The device's own surcharge and VAT
    (the online module's set-up, [online](../modules/online.md#electricity-prices-energy-charts))
    are set in one place only: there, with the tariff's `factor` 1 and
    its `surcharge` and `vat` 0, or here, with the device's at 0;
  - `share` `{share}`, 0 to 1.5 of the import price of the same hour, for
    `electricity_export` only.

  A `device` price never names a device that is not there: when its
  device is removed, and when a package or a restore brings the tariffs
  in without it, it becomes `fixed` at its `fallback` (its day, standing
  charge and the rest kept), recorded as one `tariffs.changed` the core
  made, with no person.

  Its `standing_charge` `{amount, per}` (`amount` 0 to 1,000,000, `per`
  `day`, `month` or `year`) is spread per local day ([Standing
  charges](#energy)). `capacity_fee`, for `electricity` only, is a fee on
  a kW figure of the peaks by its `basis`: `top3_hours_month`, the mean of
  the month's 3 highest hours on different days; `top_quarter_hour_month`,
  its highest quarter hour; or `mean_12_monthly_peaks`, the mean of the
  last 12 months' highest quarter hours (Flanders'). It has exactly one
  of `per_kw` (0 to 1,000,000 a kW) and `steps`, a stepped tariff
  (Norway's): 1 to 20 `{up_to_kw, amount}`, each step from the one
  before's top up to its own, the tops rising (above 0, at most 100,000
  kW) and the last `null`, the fee being the amount of the step the figure
  falls in. Its `per` is `month` (left out, the default) or `year`, of
  which each month counts a twelfth; `min_kw` (0 to 100) is the least kW
  billed: the kW billed is the larger of the figure and it. It is counted
  in `GET /energy`'s `capacity` ([The capacity fee](#energy)).
  `calorific_value` (kWh per m³) is for `gas` only.
  Prices are per unit: a kWh of electricity and of heat, a kWh of gas as
  metered after its calorific value, a m³ of water; from −100,000 to
  100,000, negative prices allowed everywhere.
- **What counts:** every medium is stored, given back and priced by `GET
  /energy` ([Energy](#energy)): electricity with its standing charges and
  its capacity fee, its export as the credit for energy returned, gas,
  water and heat in `media`.
- **Setting them:** `PUT /energy/tariffs` with `{currency, media}`
  (`EnergyTariffsSettings`) replaces the home's tariffs whole, a medium
  left out with none, and answers the new `EnergyTariffs`; someone with
  `configure` for the home, or an administrator. It is refused `invalid`
  at the field of the first fault, a JSON pointer into the body
  (`/media/electricity/tariffs/1/price/bands/2/from`): an unknown medium or
  kind; a capacity fee with both or neither of `per_kw` and `steps`, steps
  whose tops do not rise or whose last has one, or a `per` other than a
  month or a year; `share` other than for export, `capacity_fee` other than for
  electricity, `calorific_value` other than for gas; a `valid_from` that is
  not a real date, two of a medium on the same day, two null or a null one
  not first; tariffs out of the order of their days; bands that leave a
  quarter hour of a weekday or a weekend day open or put it in two (the
  pointer names the band, the message the day and the quarter hour, "a
  weekday's 06:15 is in no band"); a `device` that is not a device of the
  installation or has no `electricity_price` on its part `now` (a device
  the home's tariffs already name is taken whatever its module announces
  now, so a `PUT` of what `GET` gave always validates); more than 50
  tariffs a medium or 24 bands a tariff.
- **Back to the default:** `DELETE /energy/tariffs` takes a home other
  than the first back to the installation's default (`own` false) and
  answers what it uses then; for the first home, whose tariffs are the
  default, `409 conflict`.
- **The simple form:** `PATCH /system`'s `energy` (`SystemEnergySettings`:
  `price_per_kwh`, `currency`, `daily_charge`) sets the request's home's
  electricity tariff in force today, in place (its `valid_from` kept; with
  none in force, a fixed one valid from the start): a `fixed` tariff's
  price, or a `device` tariff's `fallback`, the home's price beside its
  price device (its device and formula kept), −100,000 to 100,000 as every
  price, with a daily standing charge (`daily_charge` left out: the
  tariff's standing charge as it was; 0: none), and the home's currency. A home on the default gets
  tariffs of its own: the default, with today's set. A body equal to what
  `GET /system` shows writes no tariff and records no `tariffs.changed`
  (the `PATCH`'s `system.changed` is recorded as `PATCH /system` always
  records it); a `daily_charge` equal to it to the fourth decimal, as a
  settings page shows it, is equal. The settings and the tariffs are
  written in one transaction, and a `PUT /energy/tariffs` sent meanwhile
  comes after it. While today's tariff is `time_of_use`, `409 conflict`
  ("set in Energy › Tariffs").
  `GET /system`'s `energy` is the summary: the home's `currency`, and
  while today's tariff is `fixed` or `device` its `price_per_kwh` (the
  price, or the fallback) and its standing charge's share of today
  (`daily_charge`).
- **Recorded:** a `PUT`, a `DELETE` and a change through `PATCH /system`
  each as one `tariffs.changed`, subject `tariffs` with the home's id
  (none of its own: no version), undone like any change. The first home's
  tariffs are changed, never taken away: the undo of their first setting
  is refused `409 not_undoable`.
- **With the home:** its tariffs travel in its package (a `tariffs` line,
  [The package](#the-package)), go back to the
  backup's with a restore of the home (a home the backup has none for goes
  back to the default; the first home, whose tariffs are the default, keeps
  its own then), and go with a flat's move-out, the flat then on the
  default; a home removed takes them with it.
- **Presets:** `GET /energy/tariffs/presets` answers `EnergyTariffPreset`
  for each zone the online module's electricity prices cover: `zone`,
  `country`, `currency`, `vat` (%), `surcharge` (per kWh in that currency,
  before VAT, or null), its `components` (`network`, the network's charges
  with metering; `taxes`, taxes, fees, levies and charges besides VAT;
  each with its `period` and `source`), `as_of` and `source` (of the VAT).
  A preset is a starting point for a `device` price, which the person
  checks against their bill: a UI fills `factor` 1, `surcharge` and `vat`
  from it. The VAT is the rate on a household's electricity, from the
  European Commission's Taxes in Europe Database
  (https://ec.europa.eu/taxation_customs/tedb/) for the members of the
  European Union and from each other country's tax authority (the answer
  names it), read on 28 November 2026. The surcharge is a published average with the fixed
  charges spread over the kWh of a household using 2,500 to 5,000 kWh a
  year: Eurostat's where it has them, the network's from
  `nrg_pc_204_c` for 2025
  (https://ec.europa.eu/eurostat/databrowser/view/nrg_pc_204_c/default/table)
  and the taxes besides VAT from `nrg_pc_204` for the first half of 2026,
  the price without VAT less the price without taxes
  (https://ec.europa.eu/eurostat/databrowser/view/nrg_pc_204/default/table);
  elsewhere the country's electricity regulator's median for 2026, without
  VAT. It is null where
  the published average holds a credit or a support spread over the kWh,
  which no price per kWh carries: in the Netherlands a yearly tax credit per
  connection, in Norway the state's electricity support, in Poland the
  price freeze of 2025.

  | Zone | Country | Currency | VAT | Network | Taxes besides VAT | Surcharge |
  |---|---|---|---|---|---|---|
  | AT | AT | EUR | 20 % | 0.0959 | 0.0236 | 0.1195 |
  | BE | BE | EUR | 6 % (homes) | 0.1196 | 0.0592 | 0.1788 |
  | CH | CH | CHF | 8.1 % | 0.124 | 0.033 | 0.157 |
  | CZ | CZ | CZK | 21 % | 2.3103 | 0.1039 | 2.4142 |
  | DE-LU | DE | EUR | 19 % | 0.113 | 0.0653 | 0.1783 |
  | DK1 | DK | DKK | 25 % | 0.5898 | 0.008 | 0.5978 |
  | DK2 | DK | DKK | 25 % | 0.5898 | 0.008 | 0.5978 |
  | FR | FR | EUR | 20 % | 0.0759 | 0.0363 | 0.1122 |
  | HU | HU | HUF | 27 % | 23.3154 | 0 | 23.3154 |
  | IT-North | IT | EUR | 10 % (homes) | 0.0444 | 0.0495 | 0.0939 |
  | NL | NL | EUR | 21 % | | | null |
  | NO2 | NO | NOK | 25 % | | | null |
  | PL | PL | PLN | 23 % | | | null |
  | SE4 | SE | SEK | 25 % | 1.1773 | 0.36 | 1.5373 |
  | SI | SI | EUR | 22 % | 0.042 | 0.0111 | 0.0531 |

  The figures are national: DK1 and DK2, IT-North, NO2 and SE4 take
  their country's.
- **Limits:** 50 tariffs per medium, 24 bands per tariff.

### The Energy device and ready-made alerts

Each home has an Energy device of the core's own (module `energy`, kind
`home_energy`), whose values are the home's figures as a whole for rules,
tiles and history ([capabilities](capabilities.md#the-homes-energy-device)),
and ready-made alerts over them, each off until turned on with one tap
(`GET /energy/alerts`, `EnergyAlerts`).

- **The device** is made by the core for every home with energy on
  ([above](#energy-is-a-switch)), when energy is turned on and at start, one
  in each, in the whole home and in no room; with energy off it is not made,
  and one that is there keeps its history with its values unknown. It cannot
  be removed (`409 conflict`), only hidden, and it stays in its home and in
  no room (`PATCH /devices/{id}` refuses `home` and `place`). It goes with its
  home; a home's package brought in, into this home or as a new one, and one
  home restored from a backup become the home's own Energy device (its id
  translated, so rules and tiles over it keep working), never a second; a
  flat's move-out clears its alerts' settings and states and its kept
  figures, so the device starts anew for the people who come. It is never counted
  in energy: not in `GET /energy`, `GET /energy/always-on`, the home's
  energy card or any sum of parts. Its values are worked out from the
  answers of `GET /energy` and `GET /energy/always-on` for the home as a
  whole (the meter of the whole home's figures when it has one): the
  month's closed days once, at start and at each local midnight, kept in
  memory; today so far on the minute when something it reads changed or a
  boundary passed ([above](#energy-is-a-switch)); always on once a day just
  after local midnight and at start. A value is written when it moved by at least 5 %,
  crossed zero, or came from or went to `unknown`, at most every 10 s.
- **Who sees it:** its figures are the home's as a whole (the
  household's total is everyone's business; who used it is not, and it names
  no device), so the device is seen, and its alerts reached and `GET
  /energy/alerts` answered, by an administrator; by someone who may see the
  home's grid or home part (`GET /energy/always-on`'s meter of the home);
  in a home with neither, by someone who may see every part its figures
  count. A guest, who sees only the rooms given, has no Energy device and
  no alerts (`GET /energy/alerts` answers `403`).
- **The alerts** (`kind`), a table of one line each (the budget's alert is
  the budget's own, under "Goals and budgets" below):

  | Alert | Kind | Fires when | Limits (at first) | Quiet after That's normal now |
  |---|---|---|---|---|
  | `left_on:<device>:<part>` | protective | the part draws more than `watts` for longer than `minutes`, by its power; a part with an estimate and no power, while it is on | `watts` 50, `minutes` 180 | 7 days, for that part |
  | `meter_silent` | protective | a meter of the whole home not heard from for 60 minutes, or unavailable (`meters_silent` above 0), for `minutes` | `minutes` 60 | 7 days, for that meter |
  | `far_above_usual` | nudge | today so far at least `percent` above a usual day by this time (`above_usual`: by the cost with a price, by the energy used in a home with solar panels or a battery), while that usual is at least 1 kWh, checked from 10:00 local | `percent` 50 | to the next local midnight |
  | `price_above` | nudge | the price now (`price_now`) above `price` | `price`: none, asked when it is turned on | to the next local midnight |
  | `water_running` | protective | the home's water runs (Water running under "Gas and water" above, `water_continuous_minutes`) for longer than `minutes`, from the run's start | `minutes` 30 | 7 days |
  | `capacity_peak` | nudge | before a new peak: the hour running (the quarter hour with a basis of quarter hours) projected above what it must stay under not to raise the capacity fee (`capacity_projected` above `capacity_threshold`, never the `kw` billed; "The capacity fee" above), while that threshold is above 0; once per hour or quarter hour that passes it | none | to the next local midnight |
  | `phase_overload` | protective | a phase's load (its current over the main fuse's `amps`, `phase_load` for the most loaded) at least `percent` for `minutes`, each phase on its own; the message names the phase | `percent` 100, `minutes` 2 | 7 days, for that phase |
  | `solar_below_forecast` | nudge | solar against its forecast (`solar_vs_forecast`, the last 2 hours) below `share` for `minutes` | `share` 0.5, `minutes` 60 | to the next local midnight |

  `meter_silent`, `far_above_usual`, `price_above` and `water_running` are always listed;
  `capacity_peak` only in a home with a grid part whose electricity tariff
  has a capacity fee, `phase_overload` only with a main fuse and phase
  currents (`phase_load`), `solar_below_forecast` only with a solar part and
  a solar forecast device; a
  `left_on` only to someone to whom its device is named (not in a room given
  to someone else) and to an administrator. A `left_on` is made for one device part
  by its first `PUT /energy/alerts/left_on:<device>:<part>`, by someone
  who may configure the home: a part of one of the home's devices that
  measures power, or that has an estimate and measures nothing (`404`
  otherwise); `DELETE` removes it. At most 200 a home.
- **Who gets one:** a protective alert goes to everyone who lives in the
  home, but those in Young ones and in Guests; a nudge only to the people
  who turned it on for themselves (`PUT /energy/alerts/{id}/mine`,
  `{on, limits}`: anyone who may see the Energy device, each with their own
  limits if they give some, in place of the home's for them; `price_above`
  needs a price, theirs or the home's). An administrator may give an alert
  its people (`people`), a list in place of the default; for a nudge, a
  person's own switch then adds them to the list or takes them off it.
  Only people who may see the Energy device are reached, and for `left_on`
  only those who may see its device. Turning a protective alert on or off,
  any alert's limits and its people need `configure` for the home
  (`PUT /energy/alerts/{id}`, `EnergyAlertSettings`; `403` otherwise); a
  nudge's `on: false` there turns it off for everyone. Settings are kept in
  `home.db` (`energy_alert`, a document of a format number per home), not
  in the record of changes.
- **Firing:** the Energy device's task looks at every alert that is on
  every minute. An alert fires when its condition has held for its time,
  once; it fires again only after the condition has cleared and held again.
  Each person it reaches gets a notification
  (`automation::notify_one`), in their own language, money beside the
  energy where there is a price ("The Iron has drawn more than 50 W for
  3 h 5 min: about 2.1 kWh, EUR 0.63 so far."), silent during quiet hours
  as a rule's is, with the cause `{by: system, id: energy_alert}` and three
  answers:
  - **I'll look** (`look`): the first closes every copy for everyone; the
    alert is no longer active and fires again only once its condition has
    cleared and held again;
  - **That's normal now** (`normal`): closes every copy too, and keeps the
    same alert quiet for the same cause until the next local midnight
    (`far_above_usual`, `price_above`, `capacity_peak`,
    `solar_below_forecast`, for that person) or for 7 days (`left_on` for
    that part, `meter_silent` for that meter, `phase_overload` for that
    phase);
  - **Make it a rule** (`rule`): closes only that person's copy; its link
    (`/energy?rule=<id>`) opens the rule editor in the app with an ordinary
    rule of the same check over the Energy device's value (or the part's
    own power for a part left on) and a notify step to the people it
    reaches now (`reaches`, never everyone, who would hold Young ones) or,
    for a nudge, the person, ready to save; the address is replaced, so Back
    does not open it again. Through a channel's button it only closes that
    person's copy.

  When the condition clears, the copies nobody answered are closed
  (`cleared`).
- **Active alerts** (`active`) are kept in memory, each with when it fired
  and its cause (`device`, `part`, `value`): a protective one to those it
  reached and to someone who may configure the home, a nudge only to the
  person it reached; a device is named
  only to someone who may see it, and not when it is in a room given to
  someone else and the asker does not administer the home. `active_alerts`
  on the Energy device counts them all. What must outlast a restart is in
  `state.db` (`energy_alert_state`, one document per home): the quiet
  moments, the open group of notifications of each active alert and the
  alerts answered I'll look while their condition holds, so an answer
  after a restart still closes every copy, and an alert active or looked
  at before it is not sent again.
- **Limits:** 200 `left_on` alerts a home; 100 people in an alert's list;
  `minutes` 1 to 10,080; `watts` up to 100,000; `percent` 1 to 10,000;
  `share` more than 0 and at most 1.

### Goals and budgets

A home may have a budget in money and a goal in energy drawn from the
grid, one of each, per billing period, and everyone who reads its energy
sees where the pace leads (`GET /energy/budget`, `EnergyBudget`).

- **Set** by someone who may configure the home (`PUT /energy/budget`,
  `EnergyBudgetSettings`): `cost` in the home's currency (its tariffs',
  [above](#tariffs)), more than 0 and at most 1,000,000, and `energy_wh`,
  more than 0 and at most 1,000,000 kWh; either may be null, not both.
  `DELETE` removes both. Kept in `home.db` (`energy_budget`, a document
  with a format number), recorded as `energy_budget.changed` (subject
  `energy_budget`, the home's id) and undone like any change; a home's
  package carries it as a line `energy_budget`, with the people of the
  package who turned the alert on, and a package's budget that `PUT` would
  refuse is skipped and counted when the home is brought in. The home's
  currency is in the answer whenever it has a price, also while nothing is
  set. A change is kept only while its home stands, checked where the
  home's removal or move away forgets its budget, so one that raced them
  brings nothing back (`404 not_found`).
- **The period** is the home's electricity billing cycle that holds now
  (`from`, `to`): from the local midnight of the billing day of its
  `electricity` tariffs ([Tariffs](#tariffs), `billing_day`; a day past a
  month's end falls on its last day: with the 31st, cycles start on
  31 January, 28 February, 29 in a leap year, and 31 March) to the next
  cycle's; the calendar month while it has none, as a billing day of 1
  gives it: `GET /energy`'s `period=billing`.
- **Spent** is the asker's own `GET /energy` answer for the period, the
  running hour included. For the budget its `cost`, the net total: priced
  by the tariff in force each hour with the standing charges
  (`fixed_cost`) and the capacity fee, less the export credit
  (`grid.credit`), gas's, water's and heat's included ([Gas and
  water](#energy)), as the bill counts it. For the goal the energy drawn
  from the grid (`grid.drawn_wh`) where the answer has a grid part, else
  the home's use, its measured and estimated energy together. So it
  follows every right `GET /energy` follows: a device the person may not
  see counts only within everything else, and someone `GET /energy`
  refuses is refused here too. `left` is the limit less spent, below zero
  once passed, never cut at 0. While `GET /energy` gives no cost, the
  budget's figures are null.
- **The projection** (`projected`): spent, and for each day left the mean
  day of the last 7 closed local days that had energy counted, of any
  medium (`days_measured`; fewer when fewer had), today counting the share
  of it still to come. A day's money is the bill's day, counted as spent
  is: electricity's cost that day less its export credit, with each
  medium's cost; the days before a medium's first tariff (`valid_from`),
  which no tariff priced (`unpriced_hours`), are left out of the budget's
  mean. Its standing charge is electricity's and each medium's
  `fixed_cost` a day charged, with the capacity fee's share, carried for
  each day left. A day's energy is the goal's, as spent's is. With
  no closed day measured
  there is none (`projected` null, `days_measured` 0); for the budget too
  with none priced. `on_track` is the
  projection at most the limit; `pass_on` the local day it passes the
  limit, while spent has not. A UI says it in one line: "What is spent so
  far, and for each day left the mean day of the last 7 days."
- **The budget alert** is a nudge (`PUT /energy/budget/alert`, `{on}`: the
  person's own switch, `alert` in their answer), so it goes only to the
  people who turn it on. It is checked once an hour, with the hourly purge,
  from each person's own figures, and sent once a period when the
  projection first passes the budget or the goal, and again only when it
  passes after being back under for a day: "At this pace November will
  cost EUR 92 (410 kWh), EUR 12 over the budget of EUR 80." for a
  calendar month, "At this pace this cycle will cost …" for a billing
  cycle, in the person's language ([Languages](#languages)), money always
  beside energy, with the answer "Show me"
  that opens `/energy`. It is silent while quiet hours make a rule's
  notifications silent, and its cause is `{by: system, id: energy_budget}`.
  Each person's switch is kept with what was sent in the period
  (`energy_budget_alert`), off as well as on, so turning it off and on
  again sends no passing twice; what was sent is saved before the alert
  goes, so a write that fails sends nothing. A person removed takes it
  along.

### The weekly line and the monthly letter

Each week and each month in a few facts, for the person who reads them
(`GET /energy/digest?period=week|month&at=`, `EnergyDigest`): what the
period used and cost against the home's usual for it, a month also against
the same month a year before, the days the home was away, the two parts
that changed it the most, always on at its end, and for a month one
suggestion. Every figure is the person's own, as `GET /energy` gives them
([Who sees what](#energy)): a device they may not see counts only within
everything else, and a part in a room given to someone else is named to
nobody else. Worked out when asked; nothing is kept.

- **The period** is the week (Monday to Sunday) or the calendar month of
  the home's time zone that holds `at`, by default the last one that has
  ended; an instant after now is now, the period that runs, counted so far
  (`as_of`). Its energy (`measured_wh`, `estimated_wh`), the energy's
  `cost` and the standing charges beside it (`fixed_cost`) are `GET
  /energy`'s for the period.
- **Against usual:** the period's usual is the sum of the usuals of its
  days that have begun, today's up to now ([Usual](#energy)); `change` is
  the headline's: `energy` and, with a price, `cost`, each the period's
  against the usual's as a share of it, `direction` `about` within 5 %
  either way, else `less` or `more`, by the cost when it has a share. While
  any of its days' usuals is not known, `usual` is null and the period's
  figures stand alone. `away_days` counts the days of the period that
  have begun and that the home spent at least half of in Holiday or Away,
  by the record of its modes, which the usual leaves out of what it rests
  on: a week away reads "less" with its reason beside it.
- **Against last year** (`last_year`, a month once it has ended): the
  same calendar month a year before, worked out as the month is, for the
  same person now, and this month against it as against the usual; null
  when nothing was counted then, and when the person's counting began
  after that month began (the first hourly row of any part counted for
  them), so that a month counted in part is never set beside a whole one.
- **The reasons** (`reasons`, at most two): the parts whose energy rose
  the most against their own usual for the period (fell the most, with
  `less`), each by at least 100 Wh a day of the period that has begun,
  the largest change first, with `wh`, `usual_wh` (each day's usual of
  the part, the median of its energy on the days that day's usual rests
  on, summed) and, with a price, `cost_change`. Only parts `GET /energy`
  names to the person in `parts`, never one that heats, cools or makes hot
  water, as the headline's reason; none while `usual` is null.
- **Always on** (`always_on`): `GET /energy/always-on`'s figure asked at
  the period's end, so over its last 7 closed days, with its yearly cost
  and the largest part it names (`part`).
- **The suggestion** (`suggestion`, a month only): one, from what is
  known, by `key`. `off_power`: of the parts always on names, the one
  with the most power when off by its estimate, at least 5 W ("The TV
  draws 10 W while off: about EUR 22 a year."); else `always_on`: the
  largest part always on names, at least 5 W ("The NAS draws at least
  30 W all the time: about EUR 66 a year."); null when nothing fits. Never
  a part that heats, cools or makes hot water. A digest never compares the
  home with other homes, nor one person with another.
- **The sun's share** (`sun_share`) is given in a home with solar once the
  home's balance counts it, and left out otherwise.
- **The weekly line:** each Monday at 08:00 home time, for the week before,
  one line in each person's notifications (Chat's Home row; the
  Notifications page for someone without chat), never on their outside
  channels: "Last week EUR 14.20 (52 kWh), 8 % less than usual. 🌿" Money
  beside the energy, and the energy alone without a price ("Last week
  52 kWh, about usual."); "about usual" within 5 %; the leaf with less; the
  days away beside the change ("(3 days away)"); the week's figures alone
  while its usual is not known. It is no push: its importance is `low`,
  whatever the hour, and quiet hours do not touch it.
- **The monthly letter:** on the 1st at 09:00 home time, for the month
  before: its title ("Energy · November 2026") and a line each for the
  month against usual and against the same month last year, each reason
  in words ("Dryer used 12 kWh more than usual (EUR 3.10)."), always on
  with its largest part, and the suggestion. In the person's notifications
  and on each of their outside channels, as every notification of theirs
  goes ([Chat kept in HomeSM](#chat-kept-in-homesm), the row Home), never
  through Remote Link; its importance is `normal`, and `low` while quiet
  hours make a rule's notifications silent.
- **Both** are in the person's language ([Languages](#languages); English
  for any other), with each language's plural forms,
  carry one button, "Show me", which opens the Energy page on that week or
  month (`/energy?period=week&day=2026-11-16`, a day of the period), and
  have the cause `{by: system, id: energy_digest}`. A person whose
  figures count no energy in the period and have no usual for it is sent
  nothing.
- **Who gets them:** both are on for everyone who lives in the home but
  Young ones, the people protective alerts reach, and off for everyone
  else; each person turns either on or off for themselves (`GET` and `PUT
  /energy/digest/mine`, `{weekly, monthly}`; a switch left out stays as it
  is), a Young one or a visitor who may see the home's energy too. A
  person's own choice, not in the record of changes, kept in `home.db`
  (`energy_digest`), a row only once they chose, which goes with the
  person, with a home removed and with a flat that moves away; a home's
  package does not carry it, so the people of a home brought in start from
  the default.
- **When the hub was off:** a line or a letter not sent at its time is sent
  when the core starts again the same local day, and skipped on any later
  day; the next comes at its own time. The core keeps the last week and the
  last month sent for each home (`state.db`, `energy_digest_sent`), saved
  before anything goes, so a restart sends none twice and a write that fails
  sends nothing. The times are home time on both sides of a clock change.
  Nothing is sent in safe mode or a demo, nor while the clock was never set.

### The power hunt

A week's mission of the home's children against what the home draws all
the time (`/energy/hunt`, `EnergyHunt`), played in the Kids view: the
team brings its always-on number down by switching off what need not be
on, and the result can become stars on a list of chores.

- **One mission per home**, at most one running. An administrator or one
  of the home's parents (the adults who live in the home and may change a
  home calendar kept in HomeSM, as for [a child's four
  wishes](#time-items)) starts it (`POST /energy/hunt`,
  `201`; `409 conflict` while one runs) and may end it early (`POST
  /energy/hunt/end`, which leaves it without a result, `ended_early`); anyone
  else is refused (`403`), and so is a wall panel, whoever it is signed in
  as (`may_lead` false there): a shared screen on the wall offers, starts,
  keeps on, ends and gives stars to nothing. It runs the 7 days
  of the home's time zone from the day it starts and ends at the end of
  the 7th (`ends`), a day the clocks change counting as one: the core
  ends it at that moment, on its timer, and after a restart at once. An
  end that cannot be kept leaves it running, in memory as on disk: a
  parent's is an error to try again, the timer's is tried again a minute
  on. It
  is kept after it ends until the next starts, so that its result can
  still become stars; a backup carries it, a home's package does not.
- **Who takes part** sees it: an administrator, the home's residents and
  a wall panel's own person. Anyone else (a guest, the inner circle) gets
  `state: none`, as when there is no mission.
- **The team's number** (`baseline`): at the start, the always-on figure
  ([above](#energy), `GET /energy/always-on`) as the person who starts
  it gets it now, with its source, its measured and estimated shares and
  its yearly energy and cost, as `EnergyAlwaysOn` gives them, in the
  home's currency ([Tariffs](#tariffs)). While nothing is known of it, a
  start is refused (`409 conflict`). A UI says it is measured when all of it is,
  guessed when none of it is, else partly guessed; `phones` says it as
  phones charging all day long, at 9 W a phone, rounded ("like 9 phones
  charging all day long" for 84 W). The numbers are the team's: everyone
  who takes part reads the same, whatever devices they may see, as the
  parent chose to share one household number.
- **The cards** (`cards`), fixed at the start: the parts of that figure
  that switch (`onoff`) and that the starter may be shown (the starter's
  start sheet is the mission's), each with its own figure as its standby
  (`standby_watts`, above 0.0 W as it is said), the largest first, at
  most 12. Never offered: the
  kinds a home needs on (`fridge`, `router`, `access_point`,
  `network_switch`, `nas`, `ups`, `alarm`, `siren`, `smoke_sensor`,
  `leak_sensor`, `lock`, `camera`, `doorbell`, `heat_pump`,
  `water_heater`, `thermostat`, `radiator_valve`, `valve`,
  `power_meter`, `grid_meter`, `home_meter`, `home_battery`,
  `solar_inverter`, `ev_charger`, `computer`, the device's or the part's),
  a meter, a source or a charger (a part whose energy role is other than
  `consumer` or waits for its question, the home's grid part among them,
  and a part with `ev_charger` or `energy_storage`), and a device on the mission's
  keep-on list (`keep_on`, at most 50), which the starter sets as it
  starts and changes while it runs (`PUT /energy/hunt/keep-on`) for what
  the model cannot know must stay on: a medical device, an aquarium, a
  freezer on a plug. `GET /energy/hunt/offer` gives the number and every
  device a start would offer now (at most 24), for the start sheet's
  "Keep this on" switches; a reader who may lead gets those the keep-on
  list keeps out as `kept`, and the list itself (`keep_on`) with only the
  devices they may see. A change of the list replaces those the asker may
  see; those they may not see stay as they were, and naming one is
  refused (`422 invalid`). A reader gets only the cards of devices they
  may see, and never one in a room given to another person (as for
  [rooms](#energy)) but for an administrator; a wall panel, as its own
  person. A card is `measured` when its part measures its own power (a
  plug that measures): switched off, its standby is gone. Else its
  standby is an estimate (a power when off, a constant estimate), which
  switching it off does not take away; only switching it off at the wall
  does, which HomeSM cannot see. `control` says the reader may control
  the device.
- **Live** (while it runs): `now_watts` is the number less the standby of
  every measured card, not kept on, whose switch is off now (a plug that
  dropped off its network is not off), and `found` how many such cards
  there are, never who switched them. A UI reads the mission again when
  it opens, every minute while it is shown (none while the page is
  hidden) and when a card's values change (`values:<device>`), at most
  every 2 s; it adds nothing up itself.
- **Taking part:** a child of the home joins in their own Kids view
  ("I'm hunting", `POST /energy/hunt/join`), or a wall panel's own person
  names one (`who`: a child of the home whom the panel's person sees, as
  a wish names one). An adult is refused (`403`), and so is `who` from
  anyone else (`403`) or naming someone who is not a child (`422
  invalid` at `/who`). `team` counts them for everyone, `hunting` says
  the reader takes part, and only a reader who may lead gets their names
  (`joined`).
- **The result** (`result`): at the end, the always-on figure for the
  mission's own 7 days, as the starter gets it with the window ending at
  its end, with
  `saved_watts`, the number at the start less it, `saved_year_wh` and,
  with the home's price, `saved_year_cost` in the home's currency, at
  the result's price (its `EnergyAlwaysOn.price`). 0 W or less, in whole watts, reads "about the same as
  last week", never blame. The team against its own last week: no figure
  of one person, no streak, no ranking, anywhere. A mission ended early
  has none (`ended_early: true`), as its window would be mostly the week
  before it; a UI says "Ended early, so there is no week to compare", and
  its stars may still be given, one suggested.
- **Show a grown-up** (`POST /energy/hunt/show`, by anyone who takes
  part, a child or a wall panel): the team's result, or its progress while
  it runs, as the home's message in the Home chat, in the home's
  language, naming no child: "Power hunt: the team brought always-on from
  84 W to 61 W, 23 W less, about EUR 50 a year." At most once an hour a
  mission (`429 limit_reached`, `limit` `hunt_show`, with
  `retry_after_s`; `shown` says when it was last), `409 chat_off` with
  chat off.
- **Stars** (`POST /energy/hunt/stars`, `list` and `stars`, 1 to 10):
  once it ended, someone who may configure that list (`403` otherwise,
  and on a wall panel) gives that many stars to each child who joined and
  is a child of the home still, on the list, once a mission (`409
  conflict` the second time), as a chore's stars are given, so that who
  reads the counts is as for any stars ([Lists kept in
  HomeSM](#lists-kept-in-homesm)). All or nothing: one change of the
  list's stars, kept with the mission marked as given, so that a failure
  gives no one any and may be tried again, and is undone by taking the
  gifts off, so that stars a chore gave meanwhile stay; then each child is
  told. The answer
  suggests one star for every 5 W saved, at least 1, since taking part
  counts (`suggested_stars`), and, until they are given and when someone
  took part, the home's lists with rewards that the reader may configure
  (`star_lists`, never on a wall panel); `stars` says what was given.
- **Kept** in `home.db` (`energy_hunt`), one document of a format number
  per home; not in the record of changes. Once it started, each write is
  of its own fields of its row (who joined, the keep-on list, when it was
  shown, its end, its stars), never a new row, so that a move-out, a
  removal or a move away that races it brings nothing of the old
  household back; a write that cannot be kept leaves memory as the disk
  is (a join that was not kept did not happen).
- **Limits:** one mission per home; 12 cards and 24 devices a start
  offers; a keep-on list of 50; 50 who take part; Show a grown-up once an
  hour.

### Tonight's plan

What the home will do in the coming hours and when, in words a partner
reads at a glance ("The car charges 01:00–04:00 (cheapest). Best time for
the washing machine: 12:00–15:00 (sunniest)"), with "Not tonight"
(`GET /energy/plan?hours=`, 1 to 48, 24 when left out, `EnergyPlan`). The
core builds it from the coming runs of the home's rules
([rules](rules.md#when-rules-run-next)) and the forecasts, so a screen adds
nothing up; `from` is now and `to` the window's end.

- **Runs** (`runs`): the moments of the window as `GET /automation/next`
  gives them, worked out and kept the same way, of the rules that command
  at least one device that counts energy, measures power or has an
  estimate, or is of the kind (the device's or a part's) `ev_charger`,
  `car`, `washer`, `dryer`, `dishwasher`, `water_heater`, `heat_pump` or
  `air_conditioner`: a lamp's evening rule is not in it. Each moment is a
  line, a rule's several each their own, the earliest first, at most 10,
  with `more` when there were more (more lines, or more than the 200
  moments the coming runs give); each with `at`, `until` where the trigger
  knows it, the devices of those
  it commands that the asker may see, `why` (`cheapest` for `best_hours`
  picking the lowest electricity price, `sunniest` for one picking the
  highest of a solar forecast, `best` for any other forecast, and `time`,
  `sun` or `calendar` for those triggers), `skipped` when it was left out,
  and `may_skip` when the asker has the right a run by hand needs
  (`control`). "Not tonight" is the rule's skip, `POST
  /automation/rules/{id}/skip` with the line's `at`, and its undo the
  `DELETE` with the line's `at` as it is then, which finds the skip even
  after the forecast moved the run: the rule stays on.
- **A run that has begun and not ended** comes first, `running`: a
  `best_hours` run whose hours began, as its trigger counts them fired,
  whose `until` is still to come and that no skip left out. It can no
  longer be left out (`may_skip` false), and its machine gets no best time
  while it runs.
- **Best times** (`best`): for each washing machine, dishwasher and
  tumble dryer (`washer`, `dishwasher`, `dryer`) the asker may see that no
  run of the window commands, the best window to start it: 2 hours, 3 for
  a dishwasher, of whole forecast hours that start from now on and end by
  `to`. With a solar forecast the asker may read (below) it is the
  sunniest window between 08:00 and 20:00 in the home's time zone
  (`sunniest`, with `mean_solar_w`, every such solar forecast of the home
  added up); else, or when no such window has
  any sun, the cheapest, where the dearest window's mean price is more than
  5 % above the cheapest's (`cheapest`, with `mean_price` per kWh in
  `currency`); else none. One line a kind, naming its devices, in the
  order washer, dishwasher, dryer; nothing is scheduled, so it has no "Not
  tonight".
- **The price of a coming hour** is what the home's electricity tariff in
  force in that hour gives it, as [`GET /energy`](#energy) prices an hour
  ([Tariffs](#tariffs)): a fixed price, which gives no cheapest window; a
  time-of-use table; or the hourly price the device of a device tariff
  published for the hour (its parts `hour_1`, … with their `starts`)
  through the tariff's formula. An hour that device has published nothing
  for yet, or one of a device in another currency than the home's, is not
  known (not the fallback), nor is an hour before the first tariff.
- **What is missing** (`missing`), so that a screen says so in place of an
  empty plan: `price` when the price of a coming hour is not known (no
  price at all, or the prices published end more than an hour before
  `to`: tomorrow's usually come in the early afternoon); `solar_forecast`
  when a solar forecast the plan read for the asker ends more than an hour
  before `to`. `as_of` is the newest reading of the forecasts read, null
  with none.
- **Who reads it:** anyone `GET /energy` answers. The devices named follow
  the asker's rights; a price device of the home is read whether the asker
  sees it or not, and never named. The sun follows the rule of the
  morning's forecast in [`GET /energy`](#energy) (`include=forecast`),
  from the same check: in a home with a solar part, every solar forecast
  is read for whoever may see a grid part (with none, a solar part) and
  none for anyone else, who gets the cheapest window, no solar figure and
  no `solar_forecast` missing; in a home with none, the solar forecasts
  the asker may see.

### Calibration by switching

A part with no meter of its own can be measured on the home's meter: the
core switches it off and on three times, reads the step in the home's
power each time and offers the median as its estimate
(`/energy/calibrate`, `EnergyCalibration`).

- **On request only,** never by a rule or a schedule, by someone who may
  configure the device (`POST /energy/calibrate`, `{device, part}`, `202`
  with the job; `403` otherwise), for a part that can take an estimate
  ([above](#energy): it switches and measures neither power nor energy;
  `invalid` at `/part` otherwise, and while its state is not known yet),
  never of a device the home needs on: the kinds the power hunt never
  offers ([The power hunt](#the-power-hunt)), the device's or the part's,
  from the one list the two share, so that a plug marked as the router it
  powers is not switched off (`invalid` at `/part`, "this device stays
  on"); of a device of the home's own that can be reached (`503
  device_unavailable`; `invalid` at `/device` for one of another home),
  in a home whose meter of its power the asker may see, every part of it
  (`invalid` at `/device` otherwise). That meter is the home's grid parts
  that measure power, else its home parts that do: `GET /energy/calibrate`
  names them (`meters`), and a screen offers the calibration only when
  there is one. One report of the meter's parts is one reading of the
  home's power, the latest of each part added up, whether the report
  holds one part or every phase; a stale or unavailable record is no
  reading, nor a report of the part's state. One calibration
  runs at a time in a home (`409 conflict`). A screen says first what will
  happen: "This turns {name} off and on three times in about 2 minutes.
  Anyone in the room will see it."
- **How it measures:** the part's state at the start is noted (`was_on`),
  and read again once the job listens to the bus: a change in between is
  anyone else's (`changed`, nothing switched). Three times (`step`, 1 to
  3): the mean of the meter's readings over 15 s; the part switched to its
  other state; the device's report of it awaited, 10 s at most, and 5 s
  more to settle; the mean over the next 15 s; the part switched back, its
  report and 5 s again. Each step is the mean with the part on less the
  mean with it off (`measured_w`), and the result the median of the three
  (`watts`), about 2 minutes in all (`ends`). A readings window is the
  readings that arrive in it, counted once every meter part has reported
  in it, never with a value held from before. For a part that dims,
  `level` is its brightness while it is measured on, read at the end of
  each window with it on, since a light may come on at another level than
  it had (Adaptive Lighting sets it as it turns on).
- **When it gives no result** (`refused`, with the steps it measured and
  `reason`): a window with fewer than 2 readings (`meter_slow`: the meter
  reports too seldom for this; the job stops there, and in the first window
  nothing was switched); else, after three steps, the first that holds of
  two steps of three with the part on not above it off (`unclear`), a
  median of at most 2 W (`too_small`), and the largest spread of the
  readings inside one window (`noise_w`, the highest less the lowest)
  above 20 % of the median (`noisy`).
- **Never a surprise.** The part ends as it began, also when the job is
  stopped (`DELETE /energy/calibrate/{id}`, by anyone who may control the
  device: it switches the part back, awaits the report and ends
  `interrupted` with `stopped`), when it fails (`failed`: `no_answer` when
  the device does not report its new state in 10 s, then the switch back is
  sent at once; `command_failed` when the switch is refused or not sent),
  and when the core stops or the safe mode is turned on while it runs (the
  core waits, 10 s and a margin of 6 s at most, for each calibration to
  put its part back before the modules stop). The part is back only when
  its report of the state it was found in is heard: a switch back that is
  refused (its module not running, outside the asker's hours), lost or not
  reported is sent again, three times within the 10 s, and when no report
  comes and the core does not hold the part in that state either, the job
  ends `failed` with `not_back`, whatever ended it before, and a screen
  says to check the device ("Check {name}: it may still be off"), never
  that it is stopped or as it was. When the part's state changes by
  anyone else while it runs, the job ends `interrupted` with `changed` and
  switches nothing again: the device's state is that person's. Jobs are
  kept in memory only, so after a restart none is left and nothing is
  switched again. Each switch goes through the command path as the
  asker's own command would, with the asker's rights, and its cause is
  the asker with the job as its
  `parent` (`{by: person, id: u_amy, parent: cal_…}`), so the activity log
  and the device's "What happened" say "calibration by Amy".
- **Offered, not applied:** a screen shows the result ("Measured 46 W (42,
  46, 47)") with "Use 46 W", which sets the estimate with `PATCH
  /devices/{id}` as any estimate is set. For a light whose estimate counts
  by its brightness and colour, measured dimmed or at a colour, the figure
  offered (`estimate_w`) is the measured one divided by the share the
  estimate counts at while it was measured on, by its `level` and colour
  then, so that the estimate counts what was measured (46 W at 60 % is
  76.7 W at full brightness); a lamp measured at full
  brightness gives the most exact one.
- **Read** (`GET /energy/calibrate/{id}`, and `GET /energy/calibrate` for
  the meters and the home's jobs, the one running and those that ended in
  the last 15 minutes) by anyone `GET /energy` answers, for a device they
  may see. A job that ended is gone after 15 minutes; a home keeps the 10
  newest.
- **Limits:** one running per home; 10 ended per home, each for
  15 minutes; 8 meter parts.
### The power-down hour

An hour the household sets to use less than usual together
(`/energy/power-down`, `EnergyPowerDown`), against a baseline of the
home's own, with its result afterwards: the team against its own last
times, never one person against another.

- **One at a time per home.** An administrator or one of the home's
  parents (as for [the power hunt](#the-power-hunt)) sets one (`POST
  /energy/power-down`, `{start, minutes}`, `201`): a start on whole 5
  minutes, at least 30 minutes and at most 7 days ahead (`422 invalid` at
  `/start` otherwise), 30 to 120 minutes long in steps of 5 (`/minutes`).
  A second while one is coming or running is `409 conflict`, and so is one
  whose baseline is not known. They may call it off before it starts
  (`DELETE /energy/power-down`; `409 conflict` once it runs); anyone else is
  refused (`403`).
- **Who takes part** sees it: an administrator, the home's residents and a
  wall panel's own person. Anyone else (a guest, the inner circle) gets
  `may_set: false` and no hours. Who set an hour (`by`) and who took part
  (`joined`) are given only to those who may set one.
- **The home's energy** in a window is the whole home as `GET /energy`
  counts it for an administrator: its whole-home meter's, else every part
  it counts, estimates included and given apart (`measured_wh`,
  `estimated_wh`), for everyone who takes part: the household's total is
  everyone's business. It is read from the 5-minute rows, and from the
  hourly rows where those are no longer kept (after 10 days); a row that
  covers the window in part, and an estimate's hour (estimates are kept by
  the hour), count by the share of their time inside it.
- **The baseline** (`EnergyPowerDownBaseline`): the median of the home's
  energy in the same window, by the local clock, on the latest 10 days of
  the same type (Monday to Friday, or Saturday and Sunday) before the
  window's day whose window has ended; each day's window starts at the same
  local time and lasts as long (on a day the clocks change, as many
  minutes; a start the clocks skip that day is the first moment after it).
  A day is left out when the home spent at least half of its window in
  Holiday or Away (by the record of its modes, [Usual](#energy)), when
  nothing the home counts has readings in it, and when it had a power-down
  hour of its own in the window. With fewer than 3 days it is not known
  (`days`), and `known_from` says when it will be if every day from now on
  has readings and is spent at home: the end of the window on the day that
  makes the third (none while nothing the home counts has readings at
  all). `GET /energy/power-down/baseline?start=&minutes=` gives it for a
  window not set yet, for the start sheet. An hour's baseline is worked out
  when it is set and again, for good, 10 minutes before it starts (the one
  before stays when it is not known then).
- **While it runs** (`so_far`, worked out when asked): the home's energy
  from the start to now, and the baseline by the same minute, its share of
  the window pro rata. A UI shows the home's power now from the live
  readings beside it.
- **The result** (`result`), 10 minutes after the end, for the rows to
  arrive: the window's energy, `saved_wh` (the baseline less it, below 0
  when the home used more), `share` (of the baseline), `direction` (`about`
  within 5 % either way, else `less` or `more`, as the headline's) and,
  with the home's price, the saving's money at the window's mean price
  (`saved_cost`, `price`, each minute at its hour's price as `GET /energy`
  takes it, in the home's currency). With no readings of anything the home
  counts in the window (the hub was off) it has none. Hours that ended are
  kept with their results 13 months and listed newest first (`last`, at
  most 12), so the household sees its last times.
- **Told** (each person's notifications, Chat's Home row, and their outside
  channels, in [their language](#languages), English for any other; the cause `{by: system, id:
  energy_power_down}`): everyone who lives in the home, Young ones too,
  since it is a family game, and no guest: when an hour is set ("Power-down hour on Saturday 5 December,
  18:00–19:00: let's use less than usual together. The home usually uses
  920 Wh then."), when it is called off, 10 minutes before it starts, and
  its result: with `less`, the saving with its money and the leaf ("…
  310 Wh less than usual (31 % less, EUR 0.09). 🌿"), with `about` or
  `more` the figures and thanks, never blame. Importance `normal`, `low`
  while quiet hours make a rule's notifications silent. A result more than
  a day late (the hub was off) is kept and not told. Nothing is sent in
  safe mode or a demo.
- **Taking part:** from the start until the result is out, a child of the
  home says "I took part" (`POST /energy/power-down/join`), or a wall
  panel's own person names one (`who`), as [the power hunt's
  join](#the-power-hunt) (`EnergyHuntJoin`, the same refusals); `team`
  counts them, `took_part` says the reader did. `409 conflict` at any other
  time.
- **Stars:** once the newest hour's result is out
  with `less`, the person who set it, when they may configure the list,
  gives the same number of stars (1 to 10) to each child who took part, on
  that list (`POST /energy/power-down/stars`, `EnergyHuntStars`), once an
  hour, through the same path as the power hunt's stars, so who reads the
  counts is as for any stars ([Lists kept in HomeSM](#lists-kept-in-homesm));
  each child is told. `409 conflict` before the result, without `less`,
  with no child, and a second time; `403` for anyone else. Until they are
  given, the setter's answer suggests one star for every 10 % saved, at
  least 1 (`suggested_stars`), with the home's lists with rewards they may
  configure (`star_lists`).
- **Kept** in `home.db` (`energy_power_down`), a row of a document with a
  format number per hour; not in the record of changes. A backup carries
  it, a home's package does not, and it goes with its home and with a flat
  that moves away.
- **Limits:** one coming or running hour per home; 30 to 120 minutes, at
  most 7 days ahead; 50 who take part; 12 hours in `last`.

### The surplus manager

A helper of the type `surplus` switches the home's loads on when the home
has power to spare and off when it has none, in their order: a water
heater, a heat pump's boost, a pool pump. It has the capability
[`surplus`](capabilities.md#the-catalogue). A home has one at most
(`429 limit_reached`); those who may configure the home add and change it.
It works from the home's power now, so while energy is off in the home
([above](#energy-is-a-switch)) it does nothing: its loads stay as they are
until energy is on again.

| Setting | Left out | What it does |
|---|---|---|
| `loads` | (required) | 1 to 10 loads in their order, the first going on first and off last, each `{device, part, watts, min_on, min_off, daily}`: a part of the home that takes `onoff` and that the person saving the helper may control, listed once (`invalid` at the load otherwise). |
| `watts` | (required) | A load's power when on, 1 to 20,000 W: the surplus it needs to go on. |
| `min_on` | `PT10M` | Once on, a load stays on at least this long (a minute to 24 hours). |
| `min_off` | `PT5M` | Once off, a load stays off at least this long (a minute to 24 hours). |
| `daily` | none | `{minutes, by}`: the load runs `minutes` (1 to 1,440) a day by `by` (`HH:MM` in the home's time zone, `24:00` the day's end; the minutes must fit between midnight and it), on the surplus when there is one and from the grid as late as it must. |
| `battery_min` | 0 | The batteries' level, in %, below which their charge is not surplus: below it they charge first. |
| `margin` | 100 | Watts kept back from the surplus, 0 to 5,000. |
| `delay` | 60 | Seconds, 10 to 600, a surplus or a shortage must last before a load is switched. |

The core writes every setting left out with its default, and `GET` gives
each. In `PATCH /devices/{id}/helper` a setting with a default given as
null takes it.

| Value | Part | What it holds |
|---|---|---|
| `power` | `main` | the surplus now, in watts; below zero while the home draws, none while the grid's figures are stale |
| `active` | `main` | how many loads it runs now: those on for the surplus or for their daily minutes |
| `on` (`onoff`) | `load_<n>` | the load's state as the load reports it, `<n>` its place in `loads` from 1 |
| `reason` | `load_<n>` | why it is on or off: `surplus`, `daily`, `off`, `held` or `stale` (below) |

- **The surplus** is worked out from the power of the home's role parts
  as the live topic adds them ([Live](#energy)): the power returned to the
  grid (the grid's power with its sign turned, so below zero while the home
  draws), plus the batteries' charging power while their level is at or
  above `battery_min` (below it their charge does not count, their
  discharge does), less `margin`. It is worked out again at each reading of
  a grid or battery part, at most once a second; nothing polls.

  > The grid returns 1,500 W and the battery charges 400 W at 62 %, with
  > `battery_min` 50: the surplus is 1,500 + 400 − 100 = 1,800 W, so after
  > `delay` the 1,500 W water heater goes on (1,800 ≥ 1,500). The grid then
  > returns 0 W while the battery still charges 400 W: 0 + 400 − 100 =
  > 300 W, too little for an 800 W pool pump. At 45 % the battery's charge
  > would not count: 1,500 − 100 = 1,400 W, and the heater would wait.

- **On:** while the surplus is at or above the next load's `watts` for
  `delay`, that load goes on (`surplus`). The next load is the first in
  the order that is off, not held and past its `min_off`.
- **Off:** while the surplus is below zero for `delay`, the last load in
  the order that is on for the surplus and has run its `min_on` goes off
  (`off`).
- **One switch at a time:** after a switch, the next waits until its
  condition has held for a whole `delay` from that switch, so the meters
  show the first before the second is decided; a daily run (below) waits
  for no `delay`, only a second after any other switch. No load goes off
  before its `min_on` or on again before its `min_off`.
- **Daily minutes:** a load with `daily` counts the minutes it was on in
  each local day, whoever switched it. From the latest moment that still
  leaves the minutes it lacks before `by`, it is on (`daily`) whatever the
  surplus: it goes on then (once past its `min_off`), or stays on if the
  surplus had it on, and nothing switches it off until its minutes are
  done; then it is a load on the surplus again. After `by` no daily run
  starts that day; one that started runs until its minutes are done.

  > `daily` `{minutes: 120, by: "16:00"}` after a cloudy morning: the
  > heater ran 30 minutes on the surplus, so it lacks 90, and at 14:30 it
  > goes on from the grid and runs until 16:00, 30 + 90 = 120 minutes.

- **Held:** a change of a load's `on` that the helper did not command (a
  person, a rule, the device's own button) holds it (`held`): the helper
  leaves it until it is switched back to the state the helper last gave
  it, or until the home's midnight. Its minutes on still count.
- **Stale figures:** while a grid part, or a battery part the surplus
  counts, has had no reading for 60 s (the live topic's `stale`), and in a
  home with no grid part, no load goes on for the surplus, and a load on
  for the surplus goes off once it has run its `min_on`, one at a time;
  every load that is not held or on for its daily minutes says `stale`. A
  daily run, which follows the clock and no figure, goes on as above.
- **Its switches** go through the command path as a rule's steps do, with
  the rights of the person who saved the helper last (`saved_by`); a switch
  they may not make fails, with why. Each is in the home's activity log
  with the helper as its cause (`{by: device, id}`) and `surplus` in its
  data, `{w, reason}`: the surplus at that moment and the load's reason
  after it, which a screen says as "Surplus 1.8 kW: water heater on".
- **Kept:** each load's minutes today, since when it is on or off, and its
  hold are written to `home.db` with the helper's settings, so a restart
  keeps them, and a change of the settings keeps them for the loads that
  stay. A load taken out of `loads`, and every load when the helper is
  removed, stays as it is.
- **Timers:** the helpers' one task wakes it exactly when a `delay`, a
  `min_on`, a `min_off`, a daily run's latest moment, the home's midnight
  or a role part's 60 s fall due.

### Bringing in history

A meter's hours from before HomeSM counted it, from a file its supplier, its
grid operator or another smart-home system wrote, so that last year's comparison and
the bills have a year behind them from the first day.

- **Sending a file:** `POST /energy/import` with the file as the body
  (`text/csv` or `application/json`, at most 16 MiB, `413 too_large`
  above; another type is `400 bad_request`) and in the query `device`
  and `part`, the meter it belongs to: any part with `energy_meter`
  (another is `invalid` at `/part`), whatever its role: a supplier's or
  grid operator's file belongs on the grid part, which a screen may say,
  and a smart-home system's statistics are kept per meter. Someone with `configure` for the home and the device. One
  file is read at a time in the installation, `409 in_use` while another
  is. `format` is `auto` (the default), `supplier_csv` or `ha_statistics`;
  `time_zone`, an IANA zone, is the one the file's times without an
  offset are in, the home's when left out.
- **A preview first:** with `preview` left out or `true` nothing is
  written, and the answer (`EnergyImport`) says how the file was read:
  its `format`, `separator` and `decimal` mark, the `unit` and whether
  the file names it (`unit_named`), whether it holds energy per interval
  or meter readings (`energy`) and whether the file or the request says
  so (`energy_named`), whether its times are each interval's
  start or end (`times`), the `time_zone` its local times were read in,
  its `interval_minutes`, the columns read and what each held
  (`columns`), the CSV header (`header`), and with a register column
  which registers were counted (`registers`); then the hours it would
  write (`hours`, `wh`, `first`, `last`, `spread_hours`), what it would
  not and why (`skipped`), and its first five hours as read (`sample`).
  A guess that is wrong is put right in the query of the next request:
  `column` (the energy's column by its number from 1, as two columns may
  share a header, or by its header; several separated by `|`), `kind`
  (`interval` or `readings`), `times`, `unit`, `decimal`, `dates`
  (`day_month` or `month_day`), `statistic` (with `several_statistics` the answer
  lists the file's, `statistics`, the first 100, each with its unit). A file
  that gives no hours has a `problem` and what was found, so a UI can
  offer the columns. With `preview=false` the same answer comes with
  the hours written (`written`), and a file with a `problem` is
  `invalid` at `/body`.
- **What is written:** each hour as a measured hour of the part, as
  HomeSM's own are kept (by UTC hour, its energy only), flagged
  `brought_in` (and `spread` where it holds a share of a rise across
  missing readings). It counts in `GET /energy`, its comparison and its
  bills, in `/history/samples` and in `GET /energy/export` like any
  other hour, priced by the tariffs of its day; its days are worked out
  again, and have hours only, no power profile. It is not a change of
  the home's settings and is not in the record of changes: `DELETE
  /energy/import?device=&part=` (`configure` as above) takes every
  brought-in hour of the part out again and answers how many
  (`removed`), and the days they were in are worked out again. `GET
  /energy/import?device=&part=` (`EnergyImported`, the same people) says
  what the part holds brought in: `hours`, and the `first` and `last`
  hour's start (none for 0), so a screen can name them before taking
  them out.
- **Before HomeSM, never into it:** only hours before the local day of
  the part's first hour HomeSM counted itself (today when it has none),
  and before the local day of the first hour an energy-from-power helper
  on the part counted, whose hours would otherwise count twice, and from
  the same date 3 years before it; the others are
  `out_of_range`, so no hour in the future is written. An hour the part
  has a row for (one brought in before) is never replaced (`stored`): a
  file sent again writes nothing more. The part's first hour HomeSM
  counted itself is kept apart at its first import, so a later file
  stops at the same day though the part's oldest hour is now one brought
  in, and an energy-from-power helper on a part with a meter of its own
  counts the same hours as before (up to that hour); `DELETE` takes it
  away with the hours. The home's package carries it beside the rows
  brought in (`energy_import` lines), and where it comes in the meter's
  oldest hour is its oldest brought-in row, as after an import here.
- **A supplier's or grid operator's CSV** (`supplier_csv`), as their
  portals give it, by hour, half hour or quarter hour:
  - **Text:** UTF-8 (a byte-order mark is passed over), UTF-16 with its
    mark, or else Windows-1252, as spreadsheet programs write it; lines
    end in CRLF or LF, and empty lines are passed over.
  - **Fields:** separated by `,`, `;` or a tab, the one that gives the
    first lines the same number of fields (a first line `sep=;`, as Excel
    writes it, says it); the first line of data is the first of that many
    fields that is neither words alone nor a key with its value (at most
    two fields filled, the first words: `Zählernummer;12345678;;`) and
    whose times are in the columns the line after it has them in (a
    period's dates are not), the header is the
    last line of words before it, and the lines before them (a meter's
    number, the period) are passed over; a file without a header is read
    by what its columns hold. A field may be in double quotes (`""` for a quote in
    it); spaces around it are dropped.
  - **Times:** a date and time in one column, or a date column with a
    clock column: ISO 8601 (with `Z`, an offset such as `+01:00` or
    `+0100`, or none), `dd.mm.yyyy HH:MM`, `dd-mm-yyyy HH:MM` or
    `yyyy-mm-dd HH:MM`, with seconds or without, `24:00` the end of the
    day; `mm-dd-yyyy` when the file's dates say so (a second field above
    12, none of the first), day first when nothing tells (`dates` puts it
    right). A `(UTC)` or `GMT` in any time column's header makes the
    file's times UTC. A header with `Von`, `Start`, `From`, `Van`, `Begin` or `Ab`
    names an interval's start, one with `Bis`, `End`, `To`, `Tot` or
    `Ende` its end; a start and an end give the interval, an end alone
    means the interval ends there, and a time column named neither is
    the interval's start (its end when it holds `24:00`).
  - **Energy:** a column of energy per interval (a header with
    `Verbrauch`, `Bezug`, `Consumption`, `Usage`, `Import`, `Verbruik`,
    `Afname`, `Levering`, `Offtake` or `Consommation`) is read before one of
    meter readings (`Zählerstand`, `Meterstand`, `Stand`, `Reading`,
    `Meter reading`, `Relevé`, `Index`; a reading's words win over a
    meter's number); several of the same kind are summed, as a day and a
    night register are. A column of a plain name (`Wert`, `Value`,
    `Volume`, `Energy`, `kWh`), or a file without a header, is taken when
    it is the only one, as energy per interval unless its figures never
    fall (each register's apart) and are at least 20 times larger than
    their largest step, which are readings (`energy_named` false); with
    more than one, `several_energy`. A column of energy returned (`Einspeisung`,
    `Rücklieferung`, `Teruglevering`, `Injectie`, `Injection`,
    `Export`, `Production`, `Feed-in`), of cost, price, power, a status or
    a meter's number is never the energy.
  - **Registers and units:** a register column (Fluvius's `Register`)
    counts its rows of energy drawn (`Afname Dag`, `Afname Nacht`,
    `Offtake`, `Bezug`, OBIS `1.8.x`) and leaves out the others
    (`Injectie Dag`, OBIS `2.8.x`), counted in `other`; a unit column
    (`Eenheid`, `Einheit`, `Unit`) leaves out rows not in kWh or Wh (gas
    in m³). The unit is the header's (`Verbrauch (kWh)`, `[Wh]`,
    `value_kwh`) or the unit column's; without one it is kWh
    (`unit_named` false), or Wh where the figures read as kWh, each
    register's apart, would draw more than a household's 43 kW.
  - **Numbers:** a number with both `.` and `,` has the later one as its
    decimal mark and the other as a thousands separator; otherwise the
    decimal mark is `,` in a file separated by `;` or tabs and `.` in one
    separated by commas, unless its numbers say otherwise. An exponent
    is read (`0E-20` is 0).
  - **Intervals:** a row with a start and an end lasts from one to the
    other, an hour at most (longer is refused, `time`); a row with only a
    start lasts to the next start, and one with only an end from the end
    before, when that is shorter than the file's most usual step, and the
    usual step otherwise (a row missing beside it), so a file whose step
    changes is read by each line. A file whose usual step is longer than
    an hour (a day's figures) is `interval_too_long`. Each interval's energy goes to the UTC hours it
    falls in, shared by time where it crosses one (an hour of India's
    +05:30), so quarter and half hours are summed into hours. An hour
    with only some of its intervals in the file has what they hold: a
    supplier that leaves out intervals in which nothing was drawn gives
    each hour all it drew.
  - **Meter readings:** a reading closes the interval that ends at it,
    and what the meter rose by since the reading before is the energy of
    the time between them. A reading lower than the one before is a
    reset: nothing is counted up to it, counting goes on from it
    (`resets`). A rise across missing readings is spread evenly over the
    time between them, up to 7 days (`spread`); a longer one is not
    counted (`gaps`). A reading less than a minute after the one before
    waits, and what the meter rose by counts with the next reading.
  - **Refused lines** (`unreadable`, by their number in `lines`, the 20 of
    the lowest numbers): fewer fields than the columns read, so a line missing only a
    column the file does not use is read, or more than 200 (`fields`),
    a time or an energy that
    cannot be read (`time`, `number`), an interval read already
    (`twice`), a negative energy per interval (`negative`), and more
    energy than the part's limit lets it draw in the time (`too_fast`,
    the limits of [Totals you can trust](#history-and-statistics)).
- **A smart-home system's statistics** (`ha_statistics`), the long-term
  statistics as people take them out of such a system:
  - the rows of its `statistics` table (or `statistics_short_term`'s,
    every 5 minutes) as CSV or as JSON (an array of objects): `start_ts`
    (seconds since 1970) or `start` (UTC), and `sum` or `state`; a file of
    several sensors names each row's with `metadata_id` or
    `statistic_id`, and `statistic` says which to read, by either
    (`several_statistics` without it); each statistic is read by its own
    rows wherever they are in the file: its figure, decimal mark,
    interval and unit;
  - the CSV or TSV of the Import Statistics integration (`statistic_id`,
    `unit`, `start`, `state`, `sum` or `delta`), its `start` a local time
    (`dd.mm.yyyy HH:MM` by default) in `time_zone`, and its JSON
    (`{timezone_identifier, entities: [{id, unit, values: [{datetime,
    sum, state, delta}]}]}`), its own zone used when `time_zone` is left
    out.

  Each row is the period from its `start`. Its `sum` (else its `state`)
  is the meter's at the period's end, so a period's energy is its `sum`
  less the period's before, and the file's first row is only where
  counting starts; `delta` is the period's energy itself. A `sum` lower
  than the one before is a reset, as a reading's; a `state` lower than
  the one before is a new cycle from 0, as such a system counts a meter
  that starts again each day, and its new figure is counted. The unit is the
  file's `unit`, else kWh (`unit_named` false). A statistic of `mean`,
  `min` and `max` only is a measurement, `no_energy`. `columns` names a
  JSON file's keys, without `index`; `column` may name `delta`, `sum` or
  `state` in place of the one taken.
- **The clocks:** local times are read in `time_zone`. In the hour that
  comes twice when the clocks go back, a time written without its offset
  is read by its order: the first time it comes it is the first of the
  two, and when it comes again after a later time of that hour it is the
  second (in a file newest first, the other way round); a time with its
  offset is read by it. An interval's end beside its start is read
  against it: the first instant after the start, at most an hour after
  it, at that clock time on either side of the change (the quarter from
  02:45 summer time ends at 03:00 summer time, written so or as 02:00
  winter time), on the start's day or, sharing its date, the next. A
  local time the clocks skip is refused (`no_such_time`), but for an
  interval's end or a reading at the moment they skip from (02:00 when
  they go to 03:00), which is that moment. A day of 23 or 25 hours gives
  that many hours. The zone's present rule is
  used for every year.

## The record of changes

Every change to the home's configuration is kept with who made it and when,
and with the versions of what it changed, before and after
([`change.schema.json`](../../contracts/schemas/change.schema.json)):
devices' names, places, kinds, icons, part names, estimates of energy and
energy settings (a part's role, parent, invert, exclusion and the
electricity that made its heat; an answer
to a role question, `energy_role.answered`, subject the device, and a meter
replaced, `energy_role.replaced`, subject the new part's device, each with
the whole energy settings of the parts it covers), devices replaced by new
hardware,
helpers and their settings,
lists, places, people's names, rights and groups, groups of people, menu
presets and what menus leave out for everyone and for one person
([above](#menus-and-presets)), the home's settings and its energy settings
(`phases_apart` and the main fuse, `energy_settings.changed`, subject
`energy_settings`, the home's id), a home's own
time zone and location, its tariffs (`tariffs.changed`, subject `tariffs`, the home's id), a building's sharing of its solar (`energy_sharing.changed`, subject `energy_sharing`, the common areas' id, in their record), its quiet hours, its zones for people, its Adaptive Lighting, each room's Room Lighting, calendars' settings and the home's calendar settings, modules turned on and off, networks stopped and
started, the homes a network serves, home screens (each owner's: the
home's, a person's, a group's, a wall panel's), wall panels, and rules,
routines, scenes and recipes, chat turned on and off with the home's
keeping times (`chat.changed`, subject `chat`, the home's id), and who set
a person's password, by whom and when (`person.password_set`, with no
versions), beside the second step's changes. A conversation's members and settings are
not configuration: their history is the conversation's own lines.
`GET /changes` lists them newest first; `POST /changes/{id}/undo` puts back
the version before one.

- **An undo is a change like any other.** It is made with the request a
  person would send to put that version back, with the asker's rights and the
  same checks: a room renamed back needs `configure` for the room, and a rule
  put back is checked like a rule being saved. A removed room comes back in
  its place with its id, so rules that named it work again. The undo is
  recorded with `undoes`, and undoing it makes the change again. Undoing
  chat's turn-on turns chat off and keeps its file. An answer to a role
  question and a meter replaced are put back by the core's own path, not
  by a request, since no request writes `declined`, `replaces` or `until`:
  each part's energy settings as the version holds them, with the rights
  an answer needs (configure of the home).
- **Changes are each home's.** A change is listed in the home it was made
  in. A device's version holds its home: undoing a move to another home
  sends the request to the home the device is in now, and moves it back
  with its room.
- **A subject's latest change is the one undone.** When the subject changed
  again after a change, its undo is refused with `changed_since`, and the
  later change is undone first.
- **What is not undone:** a device removed (its module would have to find it
  again), a person removed (their sign-ins and tokens are gone), a group of
  people removed (its people's rights were written onto them, its layers of
  the home screen went with it), a wall panel removed (its layer went with
  it), a password or a wall panel's PIN,
  a network stopped or started (it is started or stopped again on its
  page), the first run. They are listed with `undo: not_possible`.
- **Chat in the activity log** (`Activity`, `what` `chat`) holds only what
  names no conversation, for the home's administrators: chat turned on or
  off, an erase of the home's chat asked for or taken back, a keeping time
  changed, each naming who, and a night whose expiry did not run because the
  hub's clock moved by more than a day or was never set. Who joined or left
  a conversation, by whom and when, are only lines of that conversation,
  which only its members see.
- **Right after a change** the UI offers "Undo", from the `X-Change` header
  of the answer; the history in Settings lists the rest.
- **Who sees what:** an administrator sees every change; anyone else the
  changes of what they may configure and of their own home screen. A
  calendar's changes are listed only while the calendar exists for the
  person ([Owners, levels and rights](#owners-levels-and-rights)), and to
  anyone but an administrator only when they may set its settings.
- **Limits:** a year of changes is kept, at most 10,000; the versions of the
  newest changes are kept within 4 MiB together, so an older change stays
  listed without them and can no longer be undone (`not_kept`). One version
  is at most 64 KiB, the size of the largest document. A page of the list
  holds at most 200 changes.

## Speech clips for speakers

A voice's clip is played by speakers on the home network, which cannot reach
the module that made it on this machine's loopback address
([module protocol](module-protocol.md#speech-clips)). So the core serves it
on its own listener, beside the API and outside it:

- **`GET /clips/<token>.mp3`** (and `HEAD`), without a session or a token:
  the token, 32 random characters (160 bits), is the right to it, and it
  answers for 10 minutes from when the core gave the address to the
  players. The core passes the request on to the module's address and
  answers with what the module sends, as it arrives: `audio/mpeg`, its
  length, one byte range when `Range` asks for one (206), `Accept-Ranges`,
  `Cache-Control: no-store`. An address the core does not have, or no
  longer has, answers 404; so does every request from outside the home
  network (an address that is not private, link-local or this machine's,
  a tailnet's included), whatever its token. At most 4 clips are passed on at
  once; one more answers 503 with `Retry-After: 1`. One request may take
  60 s.
- **The address speakers are given** is the address the core listens on,
  with its port: listening on every address (`0.0.0.0`, the default on
  Linux), the address of the interface the default route leaves through,
  else the first connected interface's. A core that listens on
  `127.0.0.1` only gives none: the saying fails on every player with that
  reason ([rules](rules.md#say-on-a-speaker)).
- **`POST /devices/{id}/say`** has the device, a voice (a part with
  `speech`), say a text on players, as a rule's step `say` does, with the
  asker's own rights: `part`, `text` (1 to 1,000 characters), an optional
  `voice_name`, `on` (one to eight parts with `media_playback` and the
  feature `play_url`) and an optional `volume`. It needs `control` for the
  voice and for every player, and answers `202` with an operation of kind
  `say`, whose `parts` are the voice's part (the clip) and each player, each
  with its outcome and evidence as they come; it ends with the worst of
  them, its evidence "Said on 2 of 2 players.". The voice's page uses it to
  try a sentence.

## Search engines

A home is never meant to be found by a search engine, and no setting lets
one in. The name of a home's public address is no secret, as every
certificate is published in public logs, so crawlers come to it. The core tells them to stay out in four ways:

- **Every answer** the core gives a request carries the header
  `X-Robots-Tag: noindex, nofollow, noarchive, nosnippet, noimageindex`: the
  web UI's files, the API's answers, every error and refusal, the event
  connection's handshake, the MCP endpoint, a speech clip, an answer passed
  on from a linked home. It is added in one place, where an answer leaves
  the core, after every route, and replaces one the answer set itself.
- **`GET /robots.txt`** (and `HEAD`), on the core's listener beside the API,
  without a session or a token, answers `text/plain`:

  ```
  User-agent: *
  Disallow: /

  User-agent: __usage_ai-training
  Disallow: /
  ```

  The second group says the same to crawlers that collect pages to train AI
  models and read that name. It is the core's own answer: a file of that
  name among the web UI's files is never served in its place.
- **Every page** says the same in its `<meta name="robots">`: the web UI's
  page, which draws signing in, moving in and every other screen, and the
  page shown where the web UI is not installed.
- **Known crawlers are refused.** A request that arrives through the relay
  and whose `User-Agent` contains a token of
  [`contracts/crawlers.txt`](../../contracts/crawlers.txt), compared without
  regard to case, is answered `403 forbidden`. The list is built into the
  program, and a build without it fails
  ([releases](../development/release.md#one-build)): search engines, AI
  crawlers and fetchers, SEO tools, archives.
  Never refused this way: `/robots.txt`, and the addresses an AI
  assistant's own servers call (`/mcp/v1`,
  `/.well-known/oauth-protected-resource` and
  `/.well-known/oauth-authorization-server`, each as it is or with `/` and
  at least one more character behind it, and nothing else under
  `/.well-known`; `/oauth/token`,
  `/oauth/register` and `/oauth/revoke`): Claude's servers
  name themselves `Claude-User`, a name the list carries, and a connected
  assistant is a wanted client. The page a person's browser opens to
  connect one, `/oauth/authorize`, is refused like every other page, from
  away by whatever way the request came
  ([MCP](mcp.md#when-the-home-answers-from-away)). A demo refuses them at
  [its door](#the-door), however they come. Any other request on the
  home's own listener is never refused for its user agent: nothing on the
  home network is a crawler. The relay passes bytes it cannot read, so only
  the home can refuse. A refusal carries the header above like every
  answer, and so does the `401` of `/mcp/v1`.

`robots.txt` keeps crawlers that follow it from fetching anything. The
refusal is for those that fetch anyway and say who they are. The header and
the pages' tag are for what is fetched all the same, by an archive or a link
preview: nothing of the home is to be listed, kept or shown. A client that
hides what it is reads whatever needs no sign-in: the page that asks for the
password, and the home's name and version (`GET /system`).

Every answer also carries `Referrer-Policy: no-referrer`: a link that leads
out of a home's pages tells the site it leads to nothing of the home's
address.

**A path the home does not have answers `404`.** Beside the API, the event
connection, the MCP and OAuth addresses, speech clips and `/robots.txt`,
the core answers a file of the web UI's folder, and the web UI's page at
the paths its router draws a page at (`ui/src/app.tsx`, and
`/oauth/authorize`, which the page draws before the router). It compares a
path with those routes as the router does: letters without regard to case,
a route's `:name` standing for any one segment that is not empty, one `/`
at the end allowed. Every other path answers `404` (with `X-Robots-Tag`
like every answer), from the home's network and through the relay alike:
under `/api/` and `/ws/` with the API's error `not_found`, elsewhere with no
content, whether it names a file the UI does not have or anything else,
`/nothing/at/all` as well as `/wp-login.php`. Where
the web UI is not installed, its note stands at the same paths and every
other path answers `404`. The core's list of the paths (`web::PAGES`) is
compared with the UI's router by a test, so that a page added to the UI
without it fails the check.

What a connection sends that is no HTTP request the core can read (bytes
that are no request, an address or headers too long) is refused before a
request exists, by the HTTP library itself, with `400`, `414` or `431` and
no content, and the connection is closed. On a connection that arrived
through the relay that answer carries `X-Robots-Tag` with the value above
all the same when it answers what the connection sent first: the core adds
the header to it as it leaves, since nothing between a visitor and the home
can. It carries none of the other headers the core adds to its answers.
Once a request of a connection has reached the core, the core adds nothing
to the bytes that leave on it, so that no part of an answer's content can
ever be taken for such an answer: what is no request, sent behind a request
on the same connection, is answered bare. On the home's own listener such
an answer is always bare.

## A media library

A media server on the home network (a NAS's DLNA server) is a device with
a part that has `media_library`. Its music, films and pictures are browsed
folder by folder and played on the home's players:

- **`GET /devices/{id}/library`** answers one page of a folder
  (`LibraryPage`): the folder's id, how many entries it holds (`total`),
  and up to `count` of them (1 to 100, 50 when left out) from `start`
  (from 0). `part` names the library (`main` when left out), `container` a
  folder's `id` from an earlier page (the top folder when left out). An
  entry is a folder (`folder` true, with `count` where the server tells),
  or something to play: its `kind` (`audio`, `video`, `image`, `other`),
  its `url`, its `mime` type and, where the server tells, `artist`,
  `album`, `duration_s` and the address of its picture (`art`, which no
  screen shows: the UI loads nothing from other addresses).
- **Who may:** anyone who may see the device. The core asks the device's
  module at once (`library.browse`,
  [module protocol](module-protocol.md#media-libraries)) and passes the
  page on with every text and address within its limit, and only `http`
  and `https` addresses. A part that is no library answers
  `422 unsupported_command`, a folder the server does not have
  `422 invalid`, a module or a server that cannot answer
  `503 module_unavailable`.
- **Playing** an entry is the command `media_playback.play_url` with its
  `url`, on a part whose `media_playback` has the feature `play_url`,
  through `POST /devices/{id}/command` with the rights of whoever plays it:
  `control` of that player. Nothing of the library is kept by the core.

## A camera's still

A camera card shows a camera's latest still. **`GET /devices/{id}/still`**
answers it as a JPEG, of the camera part `part` names (`main` when left
out), with when it was taken (`X-Still-Taken`), how many seconds ago
(`Age`) and whether the camera answers now (`X-Still-Answering`):

- **Shared.** The core keeps the last still of each camera looked at and
  gives it to everyone who asks. One taken less than 10 s ago is given
  again, less than 60 s for a camera whose stills come through its maker's
  cloud (the part's `still_every_s`, as its module declares it, 10 to
  3,600; left out, 10); else the core asks the camera's module once
  (`camera.snapshot`, [module protocol](module-protocol.md#pictures))
  however many ask, and all of them wait for that one, 25 s at most. With `new=true` (a person
  pressed "New picture", or the camera reported something) only a still
  taken less than 3 s ago is given again; in a [demo](#a-demo) the same as
  without it, for all its visitors together. A camera that failed is asked
  again no sooner than one that answered.
- **In memory only.** A still is never written to the disk and is in no
  history, no backup and no activity log. It goes 10 minutes after someone
  last looked at that camera. At most 16 cameras' stills are kept, 16 MiB
  with those being sent, the one looked at longest ago let go first; a
  still is at most 2 MiB, a JPEG, fetched as a
  still in chat is and without its location and device data. At most 3
  cameras are asked at once, the others wait their turn; a camera more
  than the 16 while all of them are being asked is
  `429 limit_reached` (`limit` `camera_stills`, with `retry_after_s`).
- **Not a command.** Asking is no person's command: there is no operation,
  no entry in the activity log or the history, and no rule wakes. What the
  camera itself reports while it takes a picture stays its own.
- **A camera on a battery** (a device with a part that has `battery`) is
  asked only with `new=true`, for a picture wakes it and empties its
  battery. Without it the answer is its last still, however old, or `204`
  when none is kept.
- **A camera that does not answer** keeps its last still, given with
  `X-Still-Answering: false`; with none the answer is
  `503 device_unavailable`, or `503 module_unavailable` when its module
  does not run.
- **Who may:** a person who may control that camera now, as for the command
  that takes a picture, by the hours, the home network and the ended
  sessions that hold for everything ([rights](#signing-in-and-rights)); to
  anyone else it is `404 not_found`. The right to see alone, which a guest
  may have for the whole home, shows what the camera reports and the stills
  a conversation of theirs got, and opens no look into its rooms. A tool's and a home link's token are refused
  (`403 forbidden`), as for the pictures of [Chat](#chat-kept-in-homesm),
  and an AI assistant's as everywhere outside `/mcp/v1` (`401
  unauthorized`).
  With `panel`, as a page in panel mode sends it, only a camera whose card
  is on the screen that wall panel shows (`403 forbidden`), by the same
  rule as a still in Chat. A right that ends while the camera is asked
  answers nothing.
- **A camera of another home**, shown here through a
  [link](#several-homes), and any camera while a linked home is open: its
  stills stay in its own home (`422 unsupported_command`, or
  `403 forbidden` through the link). A part that takes no stills is
  `422 unsupported_command` too.
- **Served** as the pictures of Chat are: its fixed type,
  `X-Content-Type-Options: nosniff`, `Content-Security-Policy: default-src
  'none'; sandbox` and `Cache-Control: private, no-store`, so that no cache
  or browser keeps a copy.

## Language and region

How HomeSM shows things to a person (Settings › Language and region) is
theirs, the same in every home and on every device: `GET /region`,
`PUT /region` (`Region`), and `region` in `GET /session`, so that a page has
it with the person.

- **What they choose:** the `language`; the unit of `temperature`s; the
  `country` whose way of writing dates and numbers they read; the `clock`,
  24 or 12 hours; the `first_day` of the week. A field left out in an answer
  was not chosen, and what is around the reader decides:

  | | On a page | In what the core writes |
  |---|---|---|
  | `language` | the one kept in the browser, else the browser's own | the home's (the first run's), else English |
  | `temperature` | the home's (`System.units`) | the home's |
  | `country` | the browser's | the language's own way of writing |
  | `clock` | the country's | the country's, else the language's own |
  | `first_day` | the country's | not used |

- **`PUT`** takes any of them (`RegionChoice`): a field left out stays as it
  is, `null` takes the choice back. A language HomeSM is not shown in and a
  country it does not know are refused (`invalid`, with the field). It
  answers the whole `Region`. One change at a time, as with
  [menus](#menus-and-presets).
- **What the core writes for a person** follows it: notifications and the
  texts on their outside channels, the letters about energy, what a chat
  answers them, a list written out. The number signs, the clock, and the
  month before the day where English is written that way are the country's;
  the words are the language's. A request that names its language
  (`Accept-Language`, the one rule above) gets the text in that language,
  written in the person's way.
- **Never a person's own:** the time zone and the currency are the home's,
  as its rules run by the one and its bills are in the other. A rule's own
  text (`notify` and the channels it names) is one text for all it goes to.
  A wall panel shows the home's unit; its week starts on the `first_day` of
  the person it is signed in as.
- **Open pages follow:** the topic `region` carries the asker's `Region`,
  and again to every page of the person, in every home, when it changes.
- **The record of changes** has nothing of it, as of a person's own menu.
- **Kept** with the person: a backup of the installation carries it, and a
  home's package carries it for each of its people.
- **A page nobody is signed in on** (a wall panel, a demo, the sign-in page)
  has no person to keep it with: the browser keeps it.

## The event connection

A page opens one WebSocket, `/ws/v1/events`, and subscribes to the topics it
shows. Each subscription is answered with the current state, then only with
changes. A `sub` of a topic the connection already holds is passed over and
answered with nothing. Nothing is polled.

| Topic | Carries |
|---|---|
| `system`, `devices`, `places`, `modules` | the resource, then its changes |
| `values:<device>`, `values:<place>`, `values:all` | readings of one device, of every device in a place, or of the whole home |
| `operations` | operations and their outcomes |
| `rules` | runs starting and ending, with their results |
| `activity` | new entries of the activity log |
| `list:<device>` | a list with its items, then the items that changed, and `{id, removed}` for one that left it |
| `presence` | who is home and the household as `GET /presence` answers the asker, then the same whole object whenever it changes |
| `groups` | the groups of people as `GET /people/groups` answers the asker, then the whole list whenever a group or who is in one changes |
| `region` | how HomeSM shows things to the asker as `GET /region` answers it, then the whole of it whenever they change it, on any device and in any home ([above](#language-and-region)) |
| `adaptive_lighting` | the home's Adaptive Lighting as `GET /adaptive-lighting` answers it, then the whole of it again whenever it changes ([above](#adaptive-lighting)) |
| `room_lighting` | the home's Room Lighting as `GET /room-lighting` answers the asker, then the whole of it again whenever it changes ([above](#room-lighting)) |
| `energy` | the home's power now as an `EnergyLive` with what the asker may see (the grid, the sun, the battery, the chargers, the home's use, the 20 parts drawing the most, the phases, today's totals, the water and gas flowing, and for a person who may configure the home the questions waiting), then the whole object again on each change, at most once a second ([above](#energy)) |
| `hunches` | rules suggested from the home's habits as `GET /hunches` answers, for a person who may configure the home, then the whole object whenever it changes |
| `phones` | the asker's phones with the app and their pairing as `GET /phones` answers it, then the whole of it again whenever it changes ([above](#phones-with-the-app)) |
| `remote_link` | the home's Remote Link connection as `GET /remote-link` answers it, for an administrator of the installation (`forbidden` for anyone else), then the whole of it again whenever it changes ([below](#remote-link)) |
| `screens` | nothing at first, then `{ owner }` whenever a layer of the home screen is saved or dropped (`home`, `person:<id>`, `group:<id>`, `panel:<id>`), a wall panel changes, or the group a person follows is chosen: a wall panel reads itself again; with the owner `cards` when a [card someone made](#cards-people-made) comes, changes or goes, with the owner `pages` when a [page made by others](#pages-made-by-others) does, with the owner `drafts:<person>` when a [page an AI assistant drafted](#pages-an-ai-assistant-drafted) for them does, and with the owner `photos` when a photo of the home's [wall panels](#wall-panels) comes or goes |
| `update` | HomeSM's own update as `GET /system/update` answers it, for an administrator of the installation, then the whole object again whenever it changes ([above](#updates-of-homesm-itself)) |
| `chats` | the asker's conversations of chat, each with its name, the faces of at most 4 members, its last message's first line cut to 100 characters, unread, mentions, its alert setting and newest `seq`; then one summary whenever one changes ([above](#chat-kept-in-homesm)) |
| `chat:<cv>` | a conversation's header and its newest messages, up to 50 and 64 KiB, with `more`, `expired_before` and the epoch; then each change with its number |
| `chat_count` | two numbers for the menu's badge: conversations with unread, and mentions |

Chat adds messages and client ops of its own:

| | Carries |
|---|---|
| message `chat_alert` | to every connection, in the installation, of each person a message alerts, whatever topics it holds, naming the home, with everything a phone needs to show it ([above](#chat-kept-in-homesm)); never to a page in panel mode |
| message `chat_clear` | `{home, conversation, epoch, up_to}`, to the same connections as `chat_alert`: that person's alerts of the conversation up to that place are settled (read on any device, out of it, or the message removed or erased) |
| message `typing` | `{conversation, by, ttl_ms}`, to the connections that hold `chat:<cv>` |
| message `read` | `{conversation, epoch, by, seq}`, to the same |
| `sub` with `since` | `{"op": "sub", "topics": ["chat:cv_x"], "since": {"chat:cv_x": 412}}`: only what changed after it, as `GET .../messages?since=` answers; a topic not named there gets its full state |
| client op `resync` | `{"op": "resync", "topic": "chat:cv_x", "since": 412}`: the same answer, as the topic's `state`, without leaving the topic |
| client op `typing` | `{"op": "typing", "conversation": "cv_x"}` |

- **Which conversations a client holds.** A client holds `chat:<cv>` only
  for the conversations open on the screen or on a Chat card. It follows
  the others through `chats`, whose summaries carry each one's newest
  number, and catches up with `since` when one is opened.
- **A subscription with `since`.** After a `reload`, or when the connection
  opens again, a client subscribes to each conversation it has open with
  `since` set to the last number it applied, never without it. A client that
  still sees a number missing asks again from its last one with `resync`,
  without leaving its other topics. A state or a change whose `epoch` is not
  the one the client holds counts as `reset`: the client drops its copy and
  loads again. A `sub` with `since` names no epoch, so its answer may be of
  another epoch without being a `reset`; the client then sees the epoch and
  loads the topic anew. Since a `sub` of a topic the connection holds is
  passed over, a client that loads a topic anew leaves it first (`unsub`)
  and subscribes to it again.
- **Delivery to chosen connections.** `chat_alert` and `chat_clear` go only
  to the connections of the people they concern, through a queue of 32 for
  each connection, the oldest dropped. Writing marks and read marks do not
  travel on the core's event bus at all: they go to the connections
  concerned through a short queue for each, of 8, the oldest dropped, which
  exists only while a conversation is open; a read mark that was dropped is
  made good by the next answer. No amount of typing makes a page load its
  topics again. The changes of `chats` and `chat_count` go beside the bus
  too, to the connections of the person they concern, through a queue of 8
  frames for each, in which a conversation's newer summary takes the place
  of one that still waits; when it overflows, that topic alone is told to
  load again (`{"type": "reload", "topic": "chats"}`).
- **One event on the bus for each chat change,** of at most 2 KiB, with the
  frames of `chat:<cv>` made once for the people whose connections hold the
  conversation; a larger one goes as its number and size with the frames
  that fit (being out first, then bare numbers), and its other frames, made
  once in the same way, wait beside the bus in the queue of each connection
  that holds the topic (at most 16 frames and 512 KiB for a connection, the
  oldest dropped) until the number reaches the connection, which sends it
  as the change it is. A message's alerts go beside it through each
  connection's own queue, never as an event of their own. Live changes come
  in order and without holes: the core sends a change from the step that
  stored it, and a change that a connection cannot send as the next number
  (one missed, or a larger one whose frame was dropped from its queue) is
  read from the disk from the last number it sent and sent as the topic's
  `state`, as `resync` answers it; a connection whose state of the topic was
  read and whose person is no longer a member is then sent being out
  (`out`) in place of the refusal.
- **A page in panel mode** opens the connection with the wall panel it is,
  `/ws/v1/events?panel=pn_…` (and so `/api/v1/homes/{id}/events`). The
  core then passes no writing mark from the connection, and sends it no
  `chat_alert` and no `chat_clear`; `chats` and `chat_count` are refused
  there with `forbidden`, and `chat:<cv>` is served as anywhere. A panel
  that is no wall panel of the person's home reaches no topic of chat
  (`invalid`, as a chat route refuses a panel that is not the home's); the
  connection's other topics are not touched. A page in panel mode in a
  browser the hub does not know as a panel opens the connection with
  `?panel=` and no id: chat sends it nothing and serves it no topic.
- **A state read from the disk.** The state of `chat:<cv>`, and an answer to
  `since` or `resync`, is read from the disk off the connection's own task.
  Meanwhile at most 64 changes to that topic are held and sent after it;
  beyond 64, that topic alone is told to load again:
  `{"type": "reload", "topic": "chat:cv_x"}`, which the client answers with a
  `sub` with `since`.
- **Being out** is the last thing on a conversation's topic
  (`{"out": true}`); the topic then ends, and subscribing again is refused
  with `not_member`. A topic of chat while chat is off is refused with
  `chat_off`, to a person whose chat is `none` with `forbidden`, and on a
  token of the kinds `tool` and `home_link` with `forbidden`: chat's topics
  take a person's session only (an AI
  assistant's token reaches no topic, as it reaches nothing outside
  `/mcp/v1`).
- **A file made anew.** When the home's chat is erased with chat on, every
  topic of chat on the home's connections is told to load again
  (`reload`); subscribing again finds the new epoch, which counts as
  `reset`, or `not_member` for a conversation that is no more.
- An answer or a frame of chat is at most 256 KiB: pages, `more` and the cut
  of a last message's first line keep it so.

**Frames of readings.** A `changed` frame of a `values:` topic carries a
list of 1 to 500 readings, each naming its device and part, of one device or
of several. The first change after a pause goes at once; what changes within
100 ms after such a frame goes in one frame when they are over. A change that
a command brought, and an event of a device (a button's press), go at once,
and what waited goes with them. What a client may rely on:

- every reading the core takes is sent once (of a live value, such as a
  radar's position, the latest of every 200 ms), and the readings of a value
  come in the order they changed, in one frame or in several;
- a frame of any other topic, chat's and `energy` apart, and the answer to
  anything the client asks come after the readings that changed before them;
- nothing else: not one frame for a change, and not that a frame's readings
  are of one device. A client goes through the list and takes each reading by
  the device, part, capability and value it names.

A connection is for one home: `/ws/v1/events` for the request's home,
`/api/v1/homes/{id}/events` for another home of this installation
([below](#homes-of-this-installation)); its topics are that home's, and
`values:all` is all of that home. Notifications for the signed-in person
arrive on every connection, each naming the home whose rule sent it. A client
that falls behind is told to subscribe again (`reload`) rather than being sent
an unbounded backlog. A connection whose person may no longer use it (their
hours ended, their rights now allow only the home network, their session
ended) is sent `refused` with the reason and closed at once. Through Remote
Link a browser's connection is opened for the home's own pages only: one
whose `Origin` is not the address it asks (`Host`) is `403 forbidden`. A
connection the core hears nothing from is sent a WebSocket ping by 120 s of
silence,
which a client answers by itself, and one that answers nothing 30 s after
it is closed then, a frame being written to it or not, and so is one whose
frame the core cannot write within 30 s (a client that reads nothing while
frames are pushed to it, its buffers full). The pings go out every 4 s
counted from the core's first event connection since it started, not by
the clock: at the first of these
points from 116 s of silence, so that every connection that fell silent
within the same 4 s is pinged at once. A connection that went away without
a word (a phone gone from the home's Wi-Fi) counts as no open connection of
its person within two and a half minutes, busy topics or not, and a page
that pings every 110 s is never pinged. When HomeSM
stops, every connection, on the home's listener and through the tunnel door
alike, and a linked home's passed on ([Multihome](#several-homes)), is closed with the code 1001 (going away) and the reason `HomeSM
stops`; the page connects again as it does after any restart. Limits: 8
connections per person (in [a demo](#a-demo) its own), 200 topics per connection, 500 readings and
100 devices per message of changes, 100 ms at most that a reading waits to
join others,
a ping by 120 s of silence, at a point every 4 s counted from the core's
first event connection, and the end 30 s after a ping not answered,
each frame written within 30 s or the end;
of chat, a frame of 256 KiB, 64 changes held for a topic read from the disk,
16 frames and 512 KiB of large changes waiting beside the bus for each
connection, 202 of a connection's topics of chat being read at once (a `sub`
beyond is answered with the topic's error `limit_reached` until some are
answered) and 4 of their answers held at once, a queue of 8 for each
connection's writing and read marks, of 8 for its frames of `chats` and
`chat_count` and of 32 for its alerts and clears, one writing mark in 3 s
from a person.
A live value (`live` in the catalogue: where a radar sees someone) comes at
most every 200 ms for each device, the latest of each value; it has no
history (`/history/samples` holds nothing of it) and no activity
([capabilities](capabilities.md#peoples-positions)).

## Homes of this installation

One installation (one core, one data folder, one backup) holds one home or
several.
An installation with one home answers every request exactly as it would
without this section: the fields below are additions that readers ignore.

- **A home is a place of type `home` at the top of the places tree.** The
  first run makes the first home, `p_home`; another is added with
  `POST /installation/homes` (`{name}`) by an administrator, empty, at most
  50 in an installation. `GET /installation` lists the homes the asker may
  open with their devices and documents, the first first, and the
  installation's `use`: a `household` (the default), one family's homes,
  in which a person's rights are for the whole installation (their right
  for the home covers every home; a right for a home's place covers that
  home) and its administrators see and manage every home, or a `building`
  ([below](#a-building)). In a household a person may open a home where
  their rights give them anything. `PATCH
  /installation/homes/{id}` renames a home (the first renames the
  installation too); `DELETE` removes a home that holds no devices, with
  its places, documents and screens, and ends the tokens made in it; a home
  that keeps a chat file is refused (`409 conflict`, with the field
  `/chat`) until its chat is erased ([chat](#chat-kept-in-homesm)). The
  first home is never removed.
- **What belongs to a home:** its places (`Place.home`), devices
  (`Device.home`) with their values, readings and activity, its rules,
  routines, scenes and recipes (whose ids are its own: two homes can each
  have `good_night`), its home screen and each person's arrangement of it,
  lists and helpers, operations of its rules, its record of changes, and
  the tokens, AI connections and links made in it (`Token.home`). **The
  networks** serve every home or the homes chosen for them
  ([below](#the-homes-a-network-serves)). **The installation's** are the
  same in every home: modules, people and their sign-ins, backups,
  updates, the safe mode, the units, and the time zone, location and
  tariffs of every home that has none of its own
  ([below](#a-homes-time-zone-and-location), [tariffs](#tariffs); `PATCH
  /system` changes them, the time zone and location in the first home
  only, and its `name` the request's home's).
- **Which home a request is for.** Plain paths answer for the request's
  home: a token's, AI connection's or link's is the home it was made in; a
  signed-in browser's is the first home the person may open
  (`Session.home`). Another home of
  this installation opens at `/api/v1/homes/{id}/api/<path>`, which is
  `<path>` in that home, and `/api/v1/homes/{id}/events`, its event
  connection: the paths Multihome uses for a linked home
  ([below](#several-homes)), answered here for a home of this
  installation (`p_…`) from a signed-in browser of a person who may open
  it. `System.home` names the request's home; `Session.homes` says how
  many the person may open.
- **Another home's things do not exist.** A device, place, document,
  operation, list or change of another home answers `404`; lists and
  topics hold the request's home's only; a document finds only its home's
  devices, places, routines and scenes, and anything else is "not found"
  at its place in the check, as a missing device is.
- **Adding devices.** A pairing window (`POST /modules/{id}/pairing`)
  belongs to the request's home, and so do the devices that join in it.
  One window per network at a time: one asked for another home while a
  window is open is `409 pairing_busy`, `retry_after_s` saying when it
  ends. A set-up conversation adds its devices to the home it was started
  in. A device that joins with no window or conversation open is the first
  home's.
- **Moving a device** to another home is `PATCH /devices/{id}` with `home`,
  by an administrator: it leaves its place (unless `place` names one in
  that home), takes its history along, and the documents of the home it
  left no longer find it. A device's name is unique within its home.
- **Several homes in one list:** `GET /homes` lists the homes of this
  installation the person may open (`local`, with their id `p_…`) after
  this one, then the linked homes; it needs Multihome only for the linked
  ones.

| Limit | Value |
|---|---|
| Homes in an installation | 50 |
| Rules, routines, scenes and recipes | 1,000 for the installation together, and in each home |
| Runs at once | 200 in each home |
| A pairing window on a network | one home at a time, at most 10 minutes |

### The homes a network serves

A network serves homes, as a device belongs to a home, and may serve
several. The core keeps, by module and network, the homes each serves, in
`home.db` (`network_home`), as it keeps a radio's room; a module never knows
it. A network without an entry serves **every home**: so does every
network until someone chooses otherwise, and an installation of one home
never has an entry.

- **A new network serves the home it was set up in,** in an installation of
  more than one home: when a set-up conversation whose `purpose` is
  `network`, started in a home, ends `done`, the networks of its module that
  appeared since it started (the module's network ids at its start and at
  its end, or within a minute after the end while the module reports them)
  serve that home alone. Modules need no change.
- **Choosing:** `PATCH /modules/{id}/networks/{network}` with `homes`, a
  list of this installation's homes, or null for every home, by those who
  turn modules on and off (an administrator of the home, in a building
  `configure` for the installation). An empty list and a home that is not
  one of this installation are `invalid` at `/homes`; leaving out a home
  that has devices on the network is `409 conflict`. With one home, a list
  that names it is kept as every home. The answer is the module. The
  change is in the record of changes (`network.changed`, subject `network`
  `<module>/<network>`, its version the `homes`), and an undo puts the
  homes before back; it is in the backups with `home.db`.
- **What a home sees:** a request for a home lists in `Module.networks` only
  the networks that serve it, every-home ones included, and so does the
  topic `modules` for each event connection. A network that serves some
  homes only names them (`homes`: the ones the asker sees in `GET
  /installation`, the first home first; `other_homes` counts the rest).
  For an asker who may open more than one of the homes it serves,
  `devices_by_home` holds each of those homes' id, name and how many of its
  devices are on it. The module's count of its devices (`devices`) is left
  out for an asker who does not see every home it serves, and a radio's
  room (`place`) everywhere but in the room's home: a flat's member learns
  nothing of another flat.
- **A home it does not serve** is refused, as for a network the module
  does not report: a pairing window on it and a set-up conversation for it
  (`invalid` at `/network`), stopping, starting and restarting it (`422`),
  a radio's room (`404`). Its homes are chosen from any home, so that a
  network can be given to another home and the change undone.
- **Who manages it:** a network that serves one home alone is stopped,
  started and restarted, and its radios are put in rooms, by those with
  `configure` for that home; one that serves several or every home keeps
  the installation's check: those who turn modules on and off stop and
  start it, and in a building its radios' rooms need `configure` for the
  installation.
- **When it goes:** the entry goes when the module, reporting `ok`, no
  longer has the network (it was removed). A home removed leaves every
  entry, and a network it alone used then serves the first home; an
  installation back to one home keeps no entry.

### Presence in each home

People's presence is kept per home ([people and
presence](#people-and-presence)): `/presence`,
`/people/{id}/presence` and its history, `Person.presence`, the topic
`presence` and the rules' presence are the request's home's. A person's
settings there (role, tracking, sharing, sources, leave delay) are that
home's, and a source is a device of that home (`invalid` otherwise). A
person tracked in one home and not in another counts for nothing in the
other.

### A home's time zone and location

A home other than the first may have a time zone of its own, a location of
its own, or both; one without uses the installation's. The first home's
are always the installation's, as its name is, so an installation with one
home has nothing of this, and one that goes back to one home keeps nothing
of it. The core keeps a row only for a home that has its own (`home_time`
in `home.db`).

- **Where it shows:** with more than one home, `InstallationHome` holds the
  home's own `time_zone` and `location` (null: the installation's) and
  `effective`, the ones in use. `System` of a request's home says the zone
  in use (`time_zone`), its location to administrators, and its `sun`;
  `own_time_zone` and `own_location` mark a home's own, so that a page of
  the installation's settings shows `PATCH /system`'s, which such a home
  does not use. With one home every answer is as it always was.
- **Setting it:** `PATCH /installation/homes/{id}` with `time_zone` (an
  IANA name) and `location`, each null to go back to the installation's.
  For the first home it is `invalid`: the first home's are changed with
  `PATCH /system`. The other way round, `PATCH /system` in a home other
  than the first is `invalid` at `/time_zone` or `/location` when it asks
  for either, and applies nothing: that home's are its own, so its
  settings page saves them here, and no request in it moves the time zone
  or location the first home and every other home use.
- **Who sets it:** in a household, a person with `configure` for the home
  (its whole, or its place); in a building, the building's administrators
  with `configure`, for flats and common areas alike, and never a flat's
  own people. A flat lies where its building does: its fixtures follow the
  building's schedules, the hours of its people and the times its rules
  use are the building's, and a resident who moved the flat's clock would
  move them all. The building's administrators set it as they set a flat's
  limits, and the flat's people see the zone in use. `location` and
  `effective.location` are shown to those who may set them; the time zone
  to everyone who sees the home.
- **What follows a home's own:** everything that is the home's own time.
  Its rules' time and sun triggers, their conditions and expressions
  (`in_time_range`, `sun_is_up`, `is_weekday`), a run's waits, and the times
  written into its notifications; its routines and scenes; its helpers'
  weekly schedules, meters' periods and dates; its lists' due dates; its
  presence (a holiday's days); the hours of the people's rights in it; the
  times its pages show, which the UI formats in `System.time_zone`; the
  times its AI connections read and write ([MCP](mcp.md)); its replays.
- **What stays the installation's:** the daily look for firmware
  updates, backups, the record of changes and every other
  instant in the API (UTC), the weekly history files (ISO weeks of UTC
  days), the statistics (by UTC hours) and a home's readings as CSV (UTC
  instants).
- **At once, and only there:** a change reaches the home's engine at that
  moment: its documents are checked again (a `sun` trigger needs a
  location), every time and sun trigger is worked out for its next moment
  and its timer set to it, and every expression that compares with a time
  (`becomes_true`, a run's `wait_until` and `wait_for`) is evaluated again
  as when such a moment comes; a delay keeps its length. Its helpers, lists
  and presence set their timers again, and its event connections their
  hours. Nothing polls, and no other home is touched. A change of the
  installation's does the same in every home that uses it.
- **The record of changes** holds it as `home.changed` (subject kind
  `home`, its version the home's own `time_zone` and `location`), in the
  home the request was made in, and an undo puts the version before back.

## A building

An installation's `use` is `building` when it holds the private homes of
a building's flats and its common areas, chosen on purpose: the first run
with `building: true` (`home_name` is the building's, the first home its
common areas), or `PATCH /installation` with `{use: "building", kinds}`
by an administrator of a household. Back to `household` only while one
home exists. An installation that never chose it answers as above, and
nothing below applies to it.

- **Each home has a kind:** a flat (`residence`) or the common areas
  (`common`). A flat with members is occupied, one without is vacant
  (`InstallationHome.occupied`).
- **Memberships.** A person signs in once and is a member of one home or
  several, with a rights document per home (`Rights`, where `home` means
  that home, and places and devices are that home's). Every request in a
  home is checked against the asker's membership there. A home's people
  are its members: `GET /people` lists them, `POST /people` adds one (a new
  person, with a sign-in or without, becomes a member with the rights
  given), `PATCH /people/{id}` with `rights` changes the membership, and
  `DELETE /people/{id}` ends it, with the person's presence there and the
  tokens made there; a person left with no membership and no installation
  right is removed. A home's members are managed by its administrators.
- **Groups are each home's.** Every home has its own
  [groups](#groups-of-people), the four ready-made ones among them, made
  and changed by its administrators; a membership is in any of the groups
  of its home, and its rights in that home are its groups' and the
  membership's together.
- **The installation right** (`Session.installation`,
  `InstallationPerson.installation`) is who runs the building, separate
  from any home's rights:

| Installation right | Gives |
|---|---|
| `none` | nothing beyond the person's homes |
| `see` | every home in `GET /installation` (an occupied flat with its name, kind, devices and members' count only), `GET /installation/people`, `GET /installation/devices`; the common areas and vacant flats to see; the alarms of every flat |
| `configure` | also: the common areas and vacant flats to configure; modules turned on and off, the homes each network serves, networks that serve several homes and their radios, pairing windows; a home's rules paused and resumed; fixtures marked |
| `administer` | also: the common areas and vacant flats to administer; homes made, renamed, given a kind and removed; the installation's use; installation rights; moving in and moving out; backups and restoring, the safe mode, updates, the installation's settings (`PATCH /system`) |

- **Which homes a person may open:** those they are members of, while
  their membership's hours apply, and, with an installation right, the
  common areas and vacant flats. An occupied flat is never opened through
  the installation right: it answers `404` as another installation's home
  would, and the building's administrators see of it only what the table
  says. Signing in needs a membership whose hours apply or an installation
  right. A person's own home (`Session.home`) is the first they may open.
- **This is a promise kept by HomeSM's rights and its record of changes.**
  Someone who holds the machine itself can read its files.
- **The alarms of a flat** reach the building's administrators: a water
  leak, smoke or carbon monoxide detected by a device of any home is a
  notification to everyone with an installation right, naming the home and
  the device, as well as to the home's own people as their rules say.
- **A home's administrators in a building** administer their home: its
  places, devices, documents, screens, lists, helpers and members. What
  belongs to the installation (above) needs the installation right:
  `403 installation_only` otherwise.
- **A flat's first member is its administrator,** at all hours and with a
  sign-in, and an occupied flat keeps one (`invalid` and `conflict`
  otherwise): the building's administrators no longer see inside it.
- **The installation right is a signed-in browser's.** A token, an AI
  connection and a link act with their person's membership in the home
  they were made in, never with the installation right.
- **Finding devices:** a pairing window belongs to the request's home, as
  in a household, so a flat's administrators open one for their flat. A
  module's set-up conversations, which may list what is heard on a network,
  and moving a device to another home are the building's administrators'
  (`configure`), but for a conversation that adds devices and proves that
  the person holds them (`Module.setup_flows`' `possession`,
  [module protocol](module-protocol.md#who-holds-the-device)): a flat's
  people who may configure it start that one in their flat, and what it
  adds is the flat's. Every step a home is shown leaves out the entries
  that name another home's devices.
- **The record of changes** of a home holds its members' changes and the
  pauses of its rules without versions: they are not undone from it.
- **Pausing a flat's rules:** `PATCH /installation/homes/{id}` with
  `{paused: true}`, by a building's administrator with `configure`,
  without seeing them: every rule of the home stops, running ones end, and
  a rule's trigger while paused leaves a trace that says so. The home's
  administrators are told who paused them, and resume them with
  `{paused: false}`. Routines and scenes run by a person are not paused.
- **Changing a home's kind** (`PATCH /installation/homes/{id}` with
  `kind`) and removing a home need it to have no members:
  `409 not_vacant` otherwise.
- **Chat is each flat's own** ([chat](#chat-kept-in-homesm)): a flat's
  administrators turn it on for their flat; it is not turned on in a vacant
  flat or in the common areas, and a move-in starts with chat off and no
  chat file. The building's administrators see nothing of a flat's chat,
  not even numbers. A flat's chat is never in the installation's backup and
  is never restored by the building's administrators; the page that turns
  chat on in a flat says so. A flat keeps at most 50 conversations, 10,000
  messages and 6 MiB of them, and 3 MiB of pictures, and no flat keeps
  anything longer than the installation's longest keeping time, 365 days.

### Common areas and what they share

- **A grant** (`Grant`, `/installation/grants`, by a building's
  administrator with `configure`) shares with one flat a place of the
  common areas with everything in it, a device, or chosen parts of a
  device, to see or to control, with or without protected kinds, and with
  or without the history of its readings. Only the common areas share;
  flats share nothing with each other.
- **In the flat** a shared device is one of its devices with `shared`
  (the common areas' name, the grant's right, `history`, the parts): in
  `GET /devices`, its values and events, the topics, and its commands,
  whose outcomes the flat sees. Its place is the common areas', not the
  flat's. It is never configured, renamed or moved from the flat; its
  history only with `history`.
- **A person's right** for a shared device is the smaller of the grant's
  right and their membership's `shared` right (`Rights.shared`; left out,
  their `home` right; a home's administrators get the grant's whole
  right); a protected kind needs the grant's and the person's right for
  protected kinds. **A rule's right** is the grant's: a flat's rules may
  name a shared device, hear its values and events, and command it.
- **Its activity:** the flat's log (`GET /history/activity`, the topic
  `activity`) holds the flat's own commands to a shared device, with their
  outcomes, and nothing else of it: not its changes, nor what other homes
  did with it. Such a command's entry names the flat (`data.asked_in`);
  the common areas' log holds it too, its cause shown as the building
  (`cause` `{by: "building"}`), so the building sees which flat used the
  entrance door and never who in it. Anywhere, a cause from another home of
  the building is shown so.
- **Withdrawing a grant** ends it at once: the flat's documents that use
  the device are checked again and find it no longer, and a command to it
  from the flat is `404`.

| Limit, in a building | Value |
|---|---|
| Members of a home | 20 |
| People with a sign-in | 500 |
| Grants a home gives | 200 |

### Shared solar

A building's solar and the common areas' use may be shared among its flats
by a stated key, each flat billed its share: its sun at the building's
solar price, its share of the common use at the common price
(`/installation/energy-sharing`, `EnergySharing`). A flat's own meter (its
grid part) counts what it takes from the building's wiring; what the
building's sun covered of that is the flat's sun, and the rest came from
the public grid.

- **Set** with `PUT /installation/energy-sharing` by a building's
  administrator with `configure` (`403 installation_only` for anyone
  else, `404` in an installation that is no building), read with `GET`:
  - `solar`: the building's solar, parts of the common areas whose role is
    `solar`;
  - `common`: the common use, parts of the common areas that count
    electricity with the role `consumer` (the lift, the stairs' lights), or
    one meter of all of it (role `grid` or `home`), none listed beside a
    part above it in the tree;
  - `key`: `by_use`, `fixed` with `shares` (`{home, share}` for each flat
    that has one, 0 to 1, adding up to at most 1), or `equal`;
  - `solar_price` and `common_price`, each `{per_kwh}` from 0 to 100,000
    in the common areas' currency, which is the installation's
    ([Tariffs](#tariffs)); one left out shares that energy without billing
    it.

  At least one part is in `solar` or `common`. The body `null` turns
  sharing off, and `GET` answers `null` while it is off. A setting holds
  from the moment it is saved (`since`): the steps before it keep the
  setting in force then, so a change never moves what earlier steps gave.
  It is refused `invalid` at the field of the first fault: a part that is
  not the common areas' or has no role above, a part twice or in both
  lists, `shares` with a key other than `fixed` or none with it, a home
  that is not a flat of the building or is named twice, shares adding up
  to more than 1 (the message gives the sum), a price while the common
  areas have no currency. Recorded in the common areas' record of changes
  as `energy_sharing.changed` (subject `energy_sharing` with the common
  areas' id), undone like any change, from the moment of the undo. A part
  that leaves the common areas and a flat that is removed or changes kind
  leave the setting, as an `energy_sharing.changed` the core makes, with no person;
  with no part left in either list, sharing is off.
- **The sun, step by step:** in each step of the balance (5 minutes where
  every part involved has its 5-minute rows, else the hour), the
  building's sun is what the `solar` parts produced, and a flat's use is
  what its grid parts drew, netted as its own answer nets them; a flat
  with no grid part takes no sun. A flat never takes more than it drew:
  - `by_use`: the sun goes to the flats in proportion to what each drew in
    the step;
  - `fixed`: each flat takes its share of the sun;
  - `equal`: each flat occupied in the step takes the same, a vacant flat
    none.

  What the flats leave goes to the common use of that step, and the rest
  back to the grid.

  > `by_use` with 2 kW of sun for an hour, flat A drawing 1 kW and flat B
  > 3 kW: A takes 2 × 1 ÷ 4 = 0.5 kWh and B 2 × 3 ÷ 4 = 1.5 kWh, nothing
  > left. With 5 kW of sun each takes what it drew, 1 and 3 kWh, and the
  > 1 kWh left goes to the common use (0.6 kWh that hour) and 0.4 kWh to
  > the grid. With the same draws and 2 kW of sun, `fixed` with A 0.5 and
  > B 0.3: A takes its 1 kWh, all it drew, B its 0.6 kWh, and 0.4 kWh is
  > left.

- **The common use** of a step is what the `common` parts counted, shared
  by the same key: `by_use` by each flat's share of what the flats drew
  over the local day, `fixed` by the shares (what they leave stays the
  building's), `equal` alike among the flats occupied in the step. It is
  billed at `common_price` whatever covered it, the sun or the grid.
- **A flat's answer** (`GET /energy`, `shared`, `EnergyShared`) gives its
  own shares and nothing of another flat or of the building's other
  flats' use: `solar_wh` with `solar_cost`, `common_wh` with
  `common_cost`, and `key` (with `fixed`, its own share). Its `grid`
  keeps what its meter drew; inside its balance each step's drawn is the
  building's sun first (the flat's share) and the public grid after it,
  so the flows bring that sun from `sun`, each part's `sun_share` and
  `ratios` count it as sun, a part's cost counts it at the solar price,
  and `grid.cost`, `energy_cost` and `co2` count only what the public
  grid gave. The net total `cost` adds `solar_cost` and `common_cost`. It
  goes with the flat's home figures, to whoever may see its grid part (in
  a flat with none, whoever may configure it), never for one device; a
  flat whose currency is not the common areas' gets the energies without
  the costs. The live topic shows a flat's meter as its grid: the shares
  are worked out by step for the energy answers only.
- **The common areas' answer** (`sharing`, `EnergySharingUse`) gives, only
  to the building's administrators with `configure` or `administer`,
  where the sun went (to the flats, the common use and the grid), the
  common use and the part of it the flats bear, and each flat's sun and
  common use with their costs. The `by_use` key reads every flat's use
  inside the core; no other answer names a flat's share, and someone with
  no installation right cannot open the common areas (`404`).
- **Kept:** each closed day's shares are kept with the day rollup, a
  flat's in its days and the building's in the common areas'; a corrected
  hour or a late reading redoes that day's shares for every flat, by the
  setting in force then. A flat's shares follow its statistics: its
  move-out deletes them with them and nothing of the setting (a `fixed`
  share stays the flat's, for its next residents), and its package carries
  none. The settings with their moments are kept in `home.db`, the last
  1,000; a day before the oldest kept is shared by it.

| Limit, shared solar | Value |
|---|---|
| Parts in `solar`; in `common` | 20; 50 |
| Shares | 50 |
| Settings kept with their moments | 1,000 |

### Limits of a building

A building's homes share one machine and the networks that serve
several of them, so each flat has limits of its own and the networks serve
the homes in turn.
A household has none of these: its limits are the installation's, as above.

- **A flat's devices and values:** at most 100 devices (helpers and lists
  included) and 1,000 values. A flat at a limit is refused what would add
  to it: a pairing window or a set-up conversation for it, a helper, a list,
  a device given or moved to it (`429 limit_reached`, `limit` `devices` or
  `values`). Nothing that exists stops, and a device that joins in a window
  already open is the flat's. A building's administrator with `administer`
  raises a flat's limits (`PATCH /installation/homes/{id}` with `limits`)
  up to the installation's, 1,000 devices and 5,000 values;
  `InstallationHome.limits` and `InstallationHome.values` say where a flat
  stands.
- **Event connections:** 64 open at once in a building, everyone's
  together, besides 8 per person (`429 limit_reached`, `limit`
  `connections`).
- **The fair turn of a network:** a command to a device on a module's
  network (a device with `network`) goes out at once while the network has
  room: 10 a second, in bursts of up to 40 after a quiet while. Past that it
  waits in the network's queue, at most 64 commands of every home together,
  and the homes that wait are served one after another, so that a scene of
  50 lamps in one flat delays that flat's commands, not its neighbour's.
  The request answers once its command is sent. A command to a device the
  common areas share takes the turn of the flat that sent it.
- **A network that is full:** a command that finds the network's queue full
  is refused with `429 limit_reached`, `limit` `network_commands` and
  `retry_after_s` 1. The person sees "This network is busy with the
  building's commands. Try again in a moment."; a rule's step that commands
  ends `failed` with the same reason in its trace.

| Limit, in a building | Value |
|---|---|
| A flat's devices, helpers and lists included | 100, raised up to 1,000 |
| A flat's values | 1,000, raised up to 5,000 |
| Event connections | 64, besides 8 per person |
| Commands to one network | 10 a second, bursts of 40, then a queue of 64, the homes in turn |

### Moving in and moving out

A flat's residents move in with an invitation and move out in one run that
leaves the flat vacant, its fixtures in place and nothing of theirs behind.

- **Fixtures** are the devices that stay with a flat when its residents
  leave: the building's thermostat, leak sensor, door lock.
  `PATCH /installation/devices/{id}` with `{fixture}` by a building's
  administrator with `configure` marks one (`InstallationDevice.fixture`);
  every other device of a flat is the residents' own.
- **An invitation** (`POST /installation/homes/{id}/invitations` with the
  resident's `name`, by a building's administrator with `administer`, for a
  flat) is a code of 12 letters and digits (`7kq2-m9xd-4hvb`), shown once
  (`Invitation.code`), good for 7 days and one use; at most 10 wait for a
  flat at once. The UI shows it with a QR code of the installation's address
  and `/move-in?code=…`. `GET` lists those waiting, without their codes;
  `DELETE /installation/invitations/{id}` withdraws one.
- **Accepting it** is `POST /invitations/accept`: with `user` and
  `password`, without being signed in, a new person with the invitation's
  name signs in (`201`, the session's cookie set); from a signed-in browser
  with the code alone, the person who signs in here already joins (`200`).
  Either way they become the flat's administrator, at all hours. A user name
  that is taken is `conflict`, without saying where. A wrong, used or old
  code is `invalid` at `/code`; wrong codes are limited as sign-ins are: 5 in
  15 minutes per network, as sign-ins count one, and for every network
  together, then a wait of 30 s doubling to 15 minutes
  (`429 too_many_attempts`).
- **Moving into a vacant flat** sets its documents aside: the rules,
  routines, scenes and recipes made while it was vacant stay, each rule
  switched off, and are listed for the residents (`GET /set-aside`). Its
  administrators take one over (`POST /set-aside/{type}/{id}`: a rule that
  was on is on again) or delete it (`DELETE /set-aside/{type}/{id}`). The
  building's administrators no longer see inside the flat from that moment.
- **A move-out** is started by a building's administrator with `administer`
  (`POST /installation/homes/{id}/move-out`) or by the flat's own
  administrators (`POST /move-out` in the flat), now or at a time (`at`) at
  most 90 days ahead; one per flat, replaced by the next, and withdrawn with
  `DELETE`. `GET` answers its check (`MoveOut`): the people who leave and
  whether they keep a sign-in for another home here, their tokens, AI
  connections and links, presence sources, the flat's documents, screens and
  lists, its history's size in readings, and its devices, each one that
  `stays` (a fixture), is `removed` from its network (the residents' own),
  or is `deleted` (a helper, a list, a device shown from another home). The
  leaving administrator may leave own devices to the flat (`keep`): they
  become fixtures. Until it runs, the flat's members are told when, and may
  download their flat and save their conversations of chat; the check says
  whether the flat keeps a chat file (`chat`). A move-out is not undone.
- **The run** is one operation (`Operation`, kind `move_out`), at its time
  on an exact timer: the memberships end, with every session, token, AI
  connection and link of the leaving people in the flat, their notifications
  and presence there; a person left with no membership and no installation
  right is removed. The residents' own devices are removed from their
  networks. Everything of the flat that is not set aside goes: documents,
  drafts, screens and each person's arrangement, lists and helpers, the
  record of changes, its tariffs (the flat then on the installation's
  default), its power-down hours, each person's switches of the weekly
  line and the monthly letter, the record of its modes (so the old
  tenants' Holiday and Away leave none of the next tenants' days out of
  the usual), and its chat file and chat's pictures, deleted as a fixed
  step. Every reading, statistic, charging session and activity entry of
  the flat's devices, the fixtures' included, and of its commands to shared
  devices, is deleted from every weekly history file and from `stats.db`, in
  batches of a day of one week's file, then of 30 days of hourly and a day
  of 5-minute statistics, so other writes go on between them; a week's file
  left at an older format (its upgrade at start failed) is deleted from in
  its own layout. The fixtures stay in their rooms, with their names put back to the
  devices' own; what the common areas share with the flat stays; the
  documents set aside come back as they were. The flat is vacant. The
  operation's `error` lists what it could not do (a device whose module is
  not running stays on its network and is to be reset before it is used
  elsewhere; a week's file of a newer format, which is not deleted from),
  and the building's administrators are told the result.
- **A home's own data** is `GET /export` (`HomeExport`, format 1): its
  places, devices, rules, routines, scenes and recipes, screens, lists with
  their items and helpers' settings, each document with its format number,
  at most 16 MiB (`limit_reached` beyond). `GET /export/history.csv` adds its
  devices' readings of the last `days` (at most the 10 kept), one line per
  reading, in time order, streamed as it is read. Both are for the home's administrators.

| Limit, in a building | Value |
|---|---|
| Invitations waiting for a flat | 10 |
| An invitation's life; its uses | 7 days; one |
| A move-out ahead | at most 90 days |
| A home's export | 16 MiB |

## Moving a home

A home moves out of one installation and into another as its **package**:
everything the home is, a line each, read and written as it streams. The
same package brings in a home someone downloaded, a flat's residents
taking theirs along included. One home is also restored from a backup
without touching the others. A whole installation, a house with one home,
moves to a new machine by its backup instead, radio networks and all
([architecture.md, "Moving to another hub"](../architecture.md#moving-to-another-hub)).
All of it is the installation's administrators' (a household's
administrators, a building's administrators with `administer`), free and
never checked against a licence. Nothing of it runs or is stored until it
is used: the package is made when asked for, and a package or a backup
sent to bring a home in is a file in the data folder only while it waits.

### The package

- **`GET /package`** (`HomePackageLine`, format 2, `application/x-ndjson`)
  is the request's home's, for its administrators from a signed-in
  browser: a line `package` with the format and where it came from; the
  home's places, parents first; its devices with their module, their id
  there (`module_device`) and what the module says of them (identifiers,
  maker, model, parts and capabilities), names, rooms, kinds, icons, their
  parts' names, kinds and estimates and each part's whole energy settings
  (its `energy`: role, parent, invert, exclusion, capacity, `made_by`,
  `declined`, `replaces` and `until`), and in a building whether each is a
  fixture; the home's energy settings (`energy_settings`: `phases_apart`
  and the main fuse), when one is set; the home's own time
  zone and location, when it has them; whether energy is on in it
  (`energy_on`, [Energy is a switch](#energy-is-a-switch)), which the home
  the package comes into takes (a package made before the switch
  says nothing, and the home it comes into is decided at the load after
  it as the upgrade decides a home: on with a device in an energy role or
  energy data of its own); helpers' settings;
  lists' items; the calendars with their owners, levels, grants and what
  their owners share (never `trusted`), and the events of those kept in
  HomeSM with their privacy, a personal calendar only with its owner's
  `package`; rules,
  routines, scenes and recipes; the layers of the home's screen, the
  home's, its people's, its groups' and its wall panels', with the groups
  they name as what they are (`group`: a ready-made one by its kind, one
  of one's own by its name; never its rights or people), the wall panels
  (`panel`: name, start, clock, photos on or off) and the groups people follow by choice
  (`screen_group`); its people's names, user names, colours,
  what the children call them, a child's four wishes and presence
  settings; the household's settings, with what changes the
  home's mode by itself; its quiet hours; its zones for people; its own
  tariffs (`tariffs`, a `device` price naming its device by its id in the
  package; one naming a device the package does not bring prices at its
  `fallback` where it is brought in, [Tariffs](#tariffs)); and the line
  `end`, so
  that a package cut off is known. With `history=true` it adds the home's
  readings, statistics and activity, each value named once by a number
  (`value`) and its rows by that number, and its charging sessions
  (`energy_session`): everything a move-out of the home deletes, the
  activity entries of its devices made while they were in another home and
  its commands to another home's devices included.
- **No secret is in it:** no password or its hash, no wall panel's PIN, no second step, rights,
  token, AI connection, link's token or module's own data (a Zigbee
  network's keys stay in the backup). An AI assistant's draft is not in it.
- **No chat is in it:** no conversation, message, picture or chat setting
  ([chat](#chat-kept-in-homesm)); a home brought in starts with chat off.
  Before a home moves its members are told and can save theirs.
- **Streamed both ways, never held whole.** The core reads the home's
  rows a few at a time (readings and statistics a bucket of time at a
  time, each of the home's values sought in it, or the whole bucket read
  when the home holds at least half of the installation's values, and the
  bucket's rows put in time order; activity 5,000 entries of one week's file at a time) and sends them in pieces of 64 KiB, two waiting at most beside the up to 408 KiB the HTTP server holds ahead of a slow reader; a reader
  reads a line at a time. A line this program does not know is skipped:
  additions never change what a line means. An addition that a reader must
  not skip raises the format: format 2 carries calendars' levels and
  events' privacy, which a reader of format 1 would drop, so that reader
  refuses the package as one of a newer format.
- **What it weighs,** measured by the core's test `what_a_package_weighs`:
  a home of 60 devices and 30 rules is a package of 35 KB, and each reading
  of its history adds 35 bytes, so ten days of 20 values a minute add
  10 MB.
- **Next to `GET /export`, not in its place:** `/export` (`HomeExport`) is
  one JSON document to read in any tool, held whole and at most 16 MiB, and
  `/export/history.csv` is for a spreadsheet; the package carries what
  bringing a home in needs (each device's module, its id there and its
  addresses; people's user names) and its history, which one document could
  hold only by being held whole, and changing format 1 of `/export` would
  change what it means.

### Bringing a home in

1. **`POST /installation/import`** with the package keeps it in the data
   folder, one at a time (the next replaces it; `DELETE` withdraws it; it
   is deleted when HomeSM starts again), and answers **the check**
   (`HomeImport`), which `GET /installation/import` works out again: a
   device paired here since is matched. It says where the home may go, what
   it brings, each device's fate and each person's.
2. **`POST /installation/import/run`** (`into`, `name`, in a building
   `kind`) is one operation (`home_import`): the home's places, devices,
   documents, screens, lists, helpers, people and their presence are written
   to `home.db` in one transaction, so nothing is applied when it fails;
   then its history in batches of 2,000 lines (readings, activity and
   5-minute statistics of the last 10 days, hourly statistics all); a week
   whose history file here is at another format (its upgrade at start
   failed, or a newer version made it) takes none of the package's rows,
   and the operation's `error` names that file. Then HomeSM restarts and
   loads it, as after a restore. The same code that loads every home at
   every start loads this one, and nothing is half applied in memory:
   modules start again and rules' runs that wait go on.

- **Where it goes:** a new home beside the others (`new`, at most 50), or
  in place of the first home while that is empty (`first`): an installation
  set up just now, with no room, device but this machine, document, screen
  or chat file, takes the package as its first home and its name.
- **Its own time zone and location** come with it, as another home here;
  a home that used its installation's uses this one's, and so does a home
  that comes in place of the first home, whose are always the
  installation's.
- **Ids stay where they are free.** A place, device, person or wall panel
  whose id is taken here gets a new one, and every reference to it in the
  documents, screens (their owners too), helpers' settings, presence, the
  tariffs' `device` price and the parts' energy settings (the devices a
  `parent`, a `made_by` or a `replaces` names) is translated as the
  package is read. A group's layer and the choice of a
  group go to the group of the same kind here (a ready-made one by its
  kind, one of one's own by its name), and are left out where there is
  none; a person's go with the person, and are left out in a building,
  whose people move in by invitation (the first home's place is `p_home` in every installation, so a
  first home always gets a new id when it comes in beside others).
- **Devices are matched by their hardware:** a device here of the same
  module with the same id there or the same address (a Zigbee address, a
  MAC address, a serial number; never an address local to one network,
  such as a Z-Wave or Matter node) that is free (new: in no room, used by
  nothing, and in a building not an occupied flat's) becomes the package's
  device (`matched`): its hardware is put under the package's id as a
  replacement puts it, its parts mapped to the package's part ids, so the
  device keeps the package's id, name, room, rules' references and history.
  A device without such a match waits for its hardware (`waiting`, below);
  one whose match something here uses already waits too (`in_use`, naming
  it). Helpers and lists come as they are (`brought`). This machine is the
  installation's: it is left out, but into the first home, where it is
  this machine. A device shown from a linked home waits too: Multihome links
  are made again, since a package holds no link's token, and the device
  shown again is put in its place.
- **Charging sessions** (`energy_session`) come in with their charger: a
  session whose charger waits (`waiting`) or is left out (`left_out`) is
  left out, and the check counts the others (`history.sessions`).
- **People come in without a sign-in:** a person whose user name a person
  here has (letter case aside) is that person (`matched`); anyone else is a
  new person without a sign-in (`new`), with their name, colour and
  presence in the new home. Rights never come with a package: administrators
  give sign-ins and rights afterwards. In a building the home comes in as
  a vacant flat or common areas, and its people are left out
  (`left_out`): a flat's people move in by invitation.
- **Limits:** the installation's (50 homes, 1,000 documents, 200 helpers,
  50 lists); in a building a flat's limits are raised to what it brings,
  within the installation's.

### A device that waits for its hardware

A device brought in or restored whose hardware is not here waits for it
(`Device.waiting`, with since when, why and the id its hardware had): it
keeps its id, name, room, kind, parts and history, rules keep naming it and
are checked against its parts, and screens show it as "Waiting for its
device". Its commands are `409 waiting_for_hardware`, and a rule's step
that commands it ends `failed` with that reason; reconnecting it is
`422 invalid`.

- **The same hardware back:** when a device joins on the same module with
  the same id there or the same address, the core puts it in the waiting
  device's place at once, as a replacement by the module (`device.replaced`
  in the record of changes, undone like any). Pairing a Zigbee device again
  on the new machine is enough.
- **Another one in its place:** `POST /devices/{id}/replace` with the new
  device ([above](#replacing-a-device)), as for a broken one; no module is
  asked to remove hardware that is not here.
- It is removed like any device.

### Moving a home out

1. **Download its package** in that home, with its history if wanted.
2. **Bring it in** on the other installation.
3. **Remove it here:** `GET /installation/homes/{id}/move-away` answers the
   check (`MoveAway`): its devices, each `removed` from its network or
   `deleted` (a helper, a list, a device shown from another home or one
   waiting), its documents, screens and lists, its history, the tokens made
   in it and the people tracked there. `POST` runs it as one operation
   (`move_away`), as a flat's move-out runs: the devices are removed from
   their networks (what a module could not remove is said, to be reset
   before it is used elsewhere), its documents, screens, lists, helpers,
   record of changes, the presence there and the tokens, AI connections and
   links made in it go, every reading, statistic and activity entry of it is
   deleted from every weekly file and from `stats.db` in batches of a day
   of one week's file, then of 30 days of hourly and a day of 5-minute
   statistics (a week's file of a newer format is not deleted from, and is
   said), and the home is removed. People stay people of the
   installation. It is not undone.

- **Chat does not move.** The check says whether the home keeps a chat file
  (`chat`). While it does, the run is refused (`409 conflict`) until the
  home's chat is erased (`POST /chat/erase`), which tells every member at
  once and leaves them 7 days to save theirs
  ([chat](#chat-kept-in-homesm)).
- **The first home is never moved away:** it is the installation's. A
  one-home installation moves to a new machine by restoring its backup there,
  with its radio networks, so its devices follow without being paired
  again; several homes move the others out and keep the first.
- **In a building** only a home without members (`409 not_vacant`): an
  occupied flat's residents download their package and move out
  ([above](#moving-in-and-moving-out)).

### Restoring one home from a backup

- **The backup's homes:** `GET /system/backups/{backup}/homes`
  (`BackupHomes`) for a kept backup, or `uploaded`: a backup sent with
  `POST /system/backups/uploaded`, kept until one of its homes is restored,
  the next replaces it or HomeSM starts again. Only `home.db`, and the
  home's chat file and pictures where chat comes back (below), are read from
  it, checked against the manifest's hash. A backup of another installation
  is restored whole (`409 conflict` for one home).
- **The check:** `GET /system/backups/{backup}/homes/{id}` (`HomeRestore`).
  **The run:** `POST .../restore`, one operation (`home_restore`), one
  transaction of `home.db`, then HomeSM restarts and loads it.
- **What goes back to the backup's:** the home's places (made since:
  removed, their devices new to place), its devices' names, rooms, kinds,
  hidden marks, icons and parts' names, its helpers' settings, its rules,
  routines, scenes and recipes (made since: removed; drafts of AI assistants
  are not restored), its screens (the home's, and those of the people,
  groups and wall panels still here), its wall panels with their PINs and
  the groups people follow, its own time zone and location (a
  home that used the installation's then uses it again), and its tariffs
  (one that used the installation's default then uses it again; a
  `device` price whose device is not here after it prices at its
  `fallback`, [Tariffs](#tariffs)). A device still here keeps its id and
  gets these back (`restored`); one in another home now stays there
  (`elsewhere`); one gone since comes back waiting for its hardware
  (`waiting`), a helper or a list with its settings and items
  (`restored`); one added since stays (`stays`). A list still here keeps
  its items.
- **What never changes:** history (no reading, statistic or activity is
  rewound or deleted), other homes, people, rights, presence, tokens and
  modules. A home removed since comes back as a home.
- **Chat** ([chat](#chat-kept-in-homesm)): a chat file the home keeps here
  stays as it is, and the check says so (`chat` `kept`). Chat comes back
  from the backup only where the home has none here, because it was never
  made here or the home's chat was erased first (`restored`), with a new
  epoch, its members told, and the messages removed since the backup back
  with it, which the page says. On opening a kept file the core takes out
  the members who are not people or groups of the restored home, and those
  the restored rights forbid, each with the conversation's line. The home's
  chat settings go back to the backup's with its other settings, but in a
  building, where only a vacant flat or the common areas are restored whole
  and chat is never on there. A coming erase of the home's chat stays as it
  is here: a restore neither asks for one nor takes one back. A keeping time
  from the backup shorter than the one that holds here waits its 7 days, its
  members told, as any change does. An occupied flat's chat is never
  restored (`none`).
- **In a building** a vacant flat and the common areas are restored as in
  a household. Of an occupied flat the building's administrators see only
  its devices as hardware (A40), so its places, names and documents, which
  are the residents', are not theirs to put back: only its fixtures gone
  since come back, waiting for their hardware, with their name and kind and
  in their room where it is still there (`fixtures_only`).

| Limit | Value |
|---|---|
| A package; a line of it | 2 GiB; 1 MiB |
| In one package | 1,000 places, 1,000 devices (helpers and lists included), 1,000 documents, 501 screens, 32 groups they name, 20 wall panels, 500 people, 25,000 list items, 5,000 values |
| Waiting to be brought in or restored from | one package; one uploaded backup |
| A package sent | pieces of 64 KiB, two waiting at most, and up to 408 KiB of them the HTTP server holds ahead of a slow reader |
| History written when a home comes in | 2,000 lines a batch |

## Several homes

A person who looks after several homes (an installer, a family with a
holiday house) turns **Multihome** on for themselves and sees every home
they look after from one place. It is opt-in per person: someone who has
not turned it on sees nothing of it, except the switch in their own
settings.

- **The switch:** `GET` and `PUT /people/{id}/multihome` (`{on}`), the
  person themselves from a signed-in browser; `Session.multihome` says it is
  on. Turned off, the Homes page and opening other homes are gone for the
  person; their links and the devices shown from them, which are this
  home's, stay. Multihome is free, as everything a home does for itself:
  `licensed` is always true.
- **The Homes page:** `GET /homes` answers this home's card (`id` `here`),
  then a card for each home the person linked. A card holds the home's
  name, whether it answers now (`online`, `unreachable`, `withdrawn`) and
  its summary: the devices the person may see there and how many do not
  answer, its networks with their state, devices and radios, what needs
  attention (an alarm, smoke, carbon monoxide or water; a module failing; a
  device that left its network; a low battery; the most pressing first, at
  most 20) and when something last happened there. Each home works out its
  own summary for its asker (`GET /system/summary`); a linked home's is read
  through the link, at most every 10 s, waiting at most 5 s.
- **Adding a home:** in the other home, an administrator makes a one-time
  code for one of its people (`POST /homes/codes`: "Add this home to
  someone's Multihome"); in this home the person enters that home's address
  and the code (`POST /homes`). As for linking a calendar
  ([above](#synced-calendars)), this is never open to a person whose rights
  hold only at some hours (a guest) or to a request from away, through
  Remote Link or the tunnel door (403): the hub sends requests to an address
  the asker gives, and says what came of it. This core redeems the code there
  (`POST /homes/join`, core to core) and keeps the link it gets. Adding the
  same home again renews the link and keeps the devices shown from it. A
  code is made in one home of an installation and the link reaches that
  home: the join answers the installation's id for its first home and
  `<id>.<home>` for another, and the links other homes hold are listed in
  the home they reach.
- **What a link may do there:** it acts with the rights there of the
  person the code was made for, narrowed to seeing and controlling, the
  right for protected kinds as they have it: it reads what they may see and
  sends the commands they may send (devices, places, routines, scenes,
  notifications' answers, a list's items, their own home screen), and
  nothing else. It never configures or administers that home: no settings,
  rules, people, tokens, codes or links, no backups, no signing in or out
  (`403 forbidden`). That person's hours apply to it; a person whose rights
  allow only the home's network gets no link (a link comes from another
  machine).
- **Opening a home:** tapping a card opens that home as it always looks. The
  browser stays on this core's address: `/homes/{id}/api/<path>` is the
  other home's `/api/v1/<path>`, and `/homes/{id}/events` its event
  connection, passed on with the link's token. Only the person who holds the
  link, with Multihome on, from a signed-in browser. The other home not
  answering is `502 home_unreachable`; a link cut there is
  `403 link_withdrawn`. When HomeSM stops, that event connection is closed
  as this home's own are, with 1001 (going away), and the connection to the
  other home is closed with it ([the event connection](#the-event-connection));
  so is one whose frame this core cannot write to the browser within 30 s
  (a browser that reads nothing), as this home's own are.
- **Devices across homes:** `POST /homes/{id}/devices` shows a device of a
  linked home in this one, as a device of the module `homes`
  ([other homes](../modules/homes.md)): live, with its commands passed on.
  It is a device of this home for everyone here, with this home's rights
  for it; showing one needs the right to configure this home. It keeps its
  name there, numbered only among the devices shown from the same home, and
  has no room here (`422` at `/place`).
- **Withdrawing:** either side can. Here, `DELETE /homes/{id}` ends the link
  at once (its proxied connections close, the devices shown from it go) and
  tells the other home. There, `GET /homes/granted` lists the links other
  homes hold (an administrator sees every one, anyone else those that act
  as themselves) and `DELETE /homes/granted/{id}` cuts one: its token ends
  at once, its next request is refused and its open event connections are
  closed.

| Limit | Value |
|---|---|
| Links a home holds, everyone's together; links to a home | 20; 20 |
| Codes waiting at once; a code's life; its uses | 10; 15 minutes; one |
| Wrong codes per network (as sign-ins count one) and for all networks together | 5 in 15 minutes, then a wait of 30 s doubling to 15 minutes |
| Proxied requests per link: at once; a minute | 8; 300 (`429 limit_reached`) |
| A proxied request's body; its answer; its time | 1 MiB; 4 MiB; 30 s |
| Proxied event connections per link; a frame | 4; 1 MiB |
| Devices shown from one home | 200 |

The other home is reached over plain HTTP on the home network or a VPN, at
the address the person gives (`http://host:port`); Remote Link's relay will
carry links encrypted.

## The marketplace

What the Marketplace page uses ([marketplace](marketplace.md),
[apps](apps.md); architecture, A80 and A81). Every request here is for administrators of the
installation (in a building, `administer`); anyone else gets
`403 forbidden`.

- **The core reads the catalogue**, because a browser of the home loads
  nothing from the internet. It fetches the catalogue, a plain file, from
  the address built into the program or the one it was given
  (`--catalogue`, [running](../running.md#the-marketplace)). The file is
  kept as it was fetched, in the data
  folder (`marketplace/catalogue.json`), and read again, its kind, its
  limits and its time against this machine's clock, every time it is used:
  nothing of a catalogue is trusted from memory, and one that no longer
  holds is deleted and neither shown nor installed from. Beside it stands
  the address it was fetched from (`marketplace/catalogue.source`): a
  catalogue kept from another address than the one the program reads now,
  or from none that is written down, is deleted the same way, so that
  nothing of another address's catalogue is shown under this address's
  labels while this address cannot be read.
- **When it reads.** `GET /marketplace` reads first when the core has not
  tried since it started, or tried more than an hour ago. `POST
  /marketplace/refresh` reads now, at most once a minute counted from the
  last try, whoever or whatever made it (`429 limit_reached`, `limit`
  `catalogue_reads`, with `retry_after_s`). By itself the core reads 24 hours
  after it last tried, whoever asked for that (`next_read`): it waits for that
  instant and does not poll. When it last tried is kept, so a restart does not
  begin the day again; a read that is due when the core starts is made a minute
  after the start.
  `read` is when the catalogue that is held was fetched, and the page shows
  it.
- **The newest catalogue fetched is the one held.** A fetched catalogue
  is not compared with the one held before, whatever
  either says of its own time (`issued`): nothing proves which is the
  later. One whose `issued` is more than a day ahead of this machine's clock is
  refused (`failure.refused` `ahead`).
- **A read that fails changes nothing that is held.** `state` stays `ready`,
  the list is the catalogue read at `read`, and `failure` says how the last
  read went wrong: `failure.why` is `unreachable` when the host could not
  be reached, `answered` when it answered and gave no catalogue (with the
  HTTP `status`: the machine reaches the internet, and the list is not
  there), `refused` when a file was fetched and is no catalogue this home
  takes.
- **Why the list is empty** is `state`:

  | `state` | What it means | `items` |
  |---|---|---|
  | `ready` | a catalogue is held | its items by name, then what is installed that it no longer lists |
  | `unreachable` | no catalogue is held, and the last read could not fetch one (`failure.detail` says what happened) | what is installed |
  | `refused` | no catalogue is held, and the one fetched last was refused; `failure.refused` says why: `too_large`, `malformed` (not JSON), `kind` (another kind of document), `ahead`, `document` (not a catalogue within its limits) | what is installed |
  | `demo` | a demo whose story brought no catalogue: nothing is fetched and nothing is listed | none |

- **The label** (`label`) is the home's word on who made an item, and the
  page draws it as an element of its own
  ([marketplace](marketplace.md#labels-and-trust)). `official_source` says
  whether the catalogue's address is the one built into the program. Only
  then is an item `official`, with what it was `tested_with` when the
  catalogue says it, or `community`, with the `author` a label may name and
  the address of the author's page, which the core makes from the login.
  An item whose catalogue names nobody a label may show, and an item of a
  level this version does not know, is left out of the list and cannot be
  installed (`404 not_found`); so is an item of HomeSM's own catalogue with a
  file from elsewhere: an app's must be from the releases of the repository
  the catalogue names for it, a data item's from the folder of the catalogue
  ([marketplace](marketplace.md#the-catalogue)). In a catalogue from any other address every
  item is `other_source`, with no author and nothing it was tested with.
  Nothing of a manifest's publisher is in the answer but `support`, where a
  problem with the item is reported. An app installed from its link is
  `unlisted`, under every catalogue: nobody checked it, and `repository`
  says where it is from.
- **An item** (`MarketItem`) is the catalogue's entry as this version of
  HomeSM can use it: its `label`; its `kind`, `name`, `summary`,
  `licence`, `source`, `support` and `languages` from its manifest (`source`
  and `support` only when they are `https` addresses of at most 500
  characters, because the page shows them as links; `name` and `summary`
  cut to the lengths the API states);
  its `versions`, the newest first, each with the versions of HomeSM it
  works with, whether that holds for this one (`fits`), its file's size, and
  `withdrawn` with the catalogue's reason when it was withdrawn; `offered`,
  the version to install (the newest that fits and was not withdrawn);
  an app's
  `repository`, `memory_mib` and `runs_on_smhub`; `blocked`, with the
  catalogue's reason, when the catalogue blocks the whole item or an app's
  repository; and `installed`, what the core recorded
  when it was installed. `installed.label` is the label the item had when
  it was installed, with the host of that catalogue for `other_source`
  (`installed.from`) and the name for `community` (`installed.author`):
  what is installed is shown as what it was, and the page says so when the
  catalogue held now gives the same id another label.
- **What this version installs** is data that something in the program
  reads (device descriptions, recipes),
  [cards](cards.md) and [apps](apps.md), the items of the kind `module`.
  Every other kind is
  listed with `installable: false` and `not_installable: kind`: looks
  (nothing reads a theme, an icon set or a language from an item) and kinds
  this version does not know. The other reasons:

  | `not_installable` | Why |
  |---|---|
  | `version` | no version of the item works with this version of HomeSM, or those that do were all withdrawn |
  | `machine` | the app has no program for this kind of machine, or this machine runs no apps: `apps` of the list is `false` |
  | `blocked` | the catalogue blocks the item |
  | `unlisted` | the catalogue does not list it: it is installed, and can be removed; an app from a link takes its new versions from its repository |

  The page does not offer such an item. Nothing is pretended: `POST
  …/install` for it answers `422 not_installable`.
- **What a version reaches** (`POST /marketplace/items/{id}/preview` with
  the `version`) is asked before it is installed, and the install and update
  questions show it. The core fetches the version's file and checks it as
  an install does, through step 3 below, and has the module for described
  devices check each description by the rules for a description from the
  marketplace ([marketplace](marketplace.md#a-description-from-the-marketplace)),
  saving nothing. The answer names, for each description, what it reaches
  (`reach`): the address the person enters, a host the description writes
  out, its MQTT topics, and which passwords go to the entered address. With
  a version installed, each description says whether that differs from what
  the installed version's reaches (`changed`, with `was`), and
  `reach_changed` whether any does. A description that breaks the rules is
  `422 item_refused` with the module's words. A recipe names no address:
  `descriptions` is empty. A card names none either: `card` is the document
  in its file, which says what devices it is given and whether it sends
  commands to them, and a file that is no card, or is another card than the
  item, is `422 item_refused`. So it is with a page, whose document is `page`. `sha256` names the file that was looked at. A
  description whose id is one built into the program says so
  (`replaces_built_in`) when the item is Official, and is `409 conflict`
  for any other; `devices` is how many devices use a description with that
  id now and run with this one once it is installed. An app has no
  `descriptions`: it can do on this machine whatever HomeSM can, and the
  question says so. The look leaves the
  module for described devices as it found it: one that is off is started
  for the look, without being turned on and with no line in the record of
  changes, and stopped again before the answer.
- **Installing** (`POST /marketplace/items/{id}/install` with the
  `version`) makes these checks in this order, and changes nothing unless
  all of them hold (but for the record of what a person changed, below):
  1. A catalogue is held (`503 catalogue_unavailable`); it lists the item
     under a label (`404 not_found`); the item's kind is one this version installs and the
     version is one the item lists (`422 not_installable`); that version is
     not the one installed (`409 conflict`) and was not withdrawn
     (`409 withdrawn`); it works with this version of HomeSM and its file is
     at most 1 MiB, an app's 16 MiB (`422 not_installable`). Versions are compared as
     versions, not as text, and the one installed is recorded as the
     catalogue writes it.
  2. When the request carries `sha256`, the file the person was shown, it
     is the one the catalogue names for the version now
     (`409 item_changed`): the catalogue may have been read again since the
     look. The page always sends it. The file is fetched from the address
     the catalogue gives, over
     HTTPS, reading no more bytes than the catalogue's `size`
     (`503 service_unavailable` when it cannot be fetched). A file that is
     gone from that address (404 or 410) means that the catalogue held is
     older than what is published: the core reads the catalogue again, once, and
     answers `409 catalogue_changed`, and the page asks for the list anew.
     Its SHA-256 and
     its length are the catalogue's (`422 item_refused`).
  3. The file is an item's file
     ([marketplace](marketplace.md#an-items-file)), read in memory: its own
     manifest names this item, this version and this kind, and, for the
     newest version, lists the same files with the same checksums as the
     manifest in the catalogue; every file it lists is in it with that
     checksum, and it holds nothing else; every path stays inside the item
     (`422 item_refused`).
  4. **Device descriptions** go to the module for described devices
     ([described devices](../modules/described.md)). Each file's name ends
     with `.device.yaml`, it is text of at most 256 KiB, and it gives itself
     an id that no other file of the item has (`422 item_refused`). The
     module is turned on when it is off (`503 module_unavailable` when it
     does not start within 20 seconds; `409 safe_mode`). Every description
     is then checked by the module's `describe` conversation, the one the
     description editor's import uses, and by the rules for a description
     from the marketplace, before any is saved: one the module refuses is
     `422 item_refused` with the module's words and `refusal`, the code of
     the first problem the module found (a code of sharing from the app:
     [marketplace](marketplace.md#sharing-from-the-app)) and the file it is
     in, whose sentence the UI shows under its general one (for a value
     the rule of how a value is written refuses, with its `line`, `at` and
     the rule's `sentence`); a description with the
     same id that the person keeps as their own, or that another item
     installed, is not replaced (`409 conflict`), and one with the id of a
     description built into the program is taken only from an Official
     item (`409 conflict` for any other). When a version of the
     item is installed and a description of this one reaches something else
     than the installed one's, or is new in it, nothing is saved unless the
     request carries `confirm_reach` (`409 reach_changed`): the person was
     shown the change. Then each is saved through the same conversation,
     and the module keeps it marked as the marketplace's; when one cannot be saved (`409 in_use`
     when devices that use the description before could not run with this
     one; `409 conflict` with the module's words when the module cannot
     keep it: its limit of 200 descriptions, a file it cannot write;
     `409 changed_since`, as "What a person changed is theirs" below says),
     those saved before it are put back as they were.
     **A recipe** item holds one file, a recipe document. It is saved in the
     request's home as `POST /automation/recipes` saves one, or as `PUT
     /automation/recipes/{id}` when this item installed it before, with the
     same check (`422 item_refused` with the problems; `403 forbidden` when
     the administrator may not configure the request's home); a recipe
     with the same id that this item did not install is not replaced
     (`409 conflict`), nor one it installed that was changed since
     (`409 changed_since`).
     **A card** item holds one file, the card, which is kept beside the
     installation's own under the item's id ([above](#cards-people-made));
     with 100 cards there already, `429 limit_reached`.
     **An app** becomes a module of the installation (`installed.module`,
     the module's `id`): its program for
     this machine is put in the module's data folder, and the module is
     turned on and started. One that does not start is not installed, and the
     version before stays (`422 item_refused`). An update keeps its devices,
     its settings and whether it is on.
  5. The core records the installation (`installed`): the item, its
     version, the label it had and the host of the catalogue it came from,
     when and by whom, the home for a recipe,
     and each file with its checksum, what it became (`as`: the
     description's id or the recipe's) and, not in the answer, a checksum
     of what the home kept of it (the description's text as the module
     keeps it, the recipe as the home stores it), what a description
     reaches, and its maker and model. The makers and models of the
     installed descriptions are listed among the `brands` of the module for
     described devices (`GET /modules`), at most 200 of
     them, so that "Add a device" finds them; `market_brands` gives each
     with its description's id and its item's label, which "Add a device"
     draws under it. A brand of an item that is not Official is left out
     when it reads as HomeSM's own or as a promise of testing
     ([marketplace](marketplace.md#a-description-from-the-marketplace)).
     The home's own descriptions stand before them, each in `own_brands`
     with its id, which "Add a device" shows with the label "Yours": the
     core reads them from the list of the module's `describe` conversation
     when the module starts, and after a step of one of the module's
     conversations answered with a `done` step.

  An install, an update and a removal are carried to their end when the
  request is given up half-way, so that nothing is saved without its
  record.
- **What a person changed is theirs.**
  Before the core replaces or removes a description or a recipe that an
  item installed, it compares what stands under the id now with the
  checksum it recorded. A description edited in the description editor, a
  recipe that was changed, and one that was deleted and saved anew under
  the same id no longer have it: the request is refused with
  `409 changed_since`, what was done before the refusal is put back, and
  that file leaves the item's record (a record with no file left goes, and
  the item is no longer installed). From then on it is the home's own:
  no item replaces or removes it, and asking again goes on without it. The
  one case that needs no refusal is a file of the version before that the
  new version no longer holds: changed, it simply stays and leaves the
  record.
- **A recipe is installed in a home**, the request's; device descriptions
  and cards are the installation's. `installed` of a recipe item is
  therefore the request's home's, and each home of an installation installs
  and removes it for itself.
- **Updating** (`POST /marketplace/items/{id}/update`) installs `offered`
  when it is newer than the installed version (`installed.update`), as
  installing that version does; `409 conflict` otherwise. It carries no
  `confirm_reach`, so a version that changes what the item reaches is
  `409 reach_changed` here and is installed with `POST …/install`. It
  carries no `sha256` either: the page updates with `POST …/install`, which
  names the file that was shown.
  Installing a named version over the installed one is the same step, in
  either direction, so going back to an earlier version that was not withdrawn is
  an install like any other. A description or recipe of the version before
  that the new one no longer holds is removed, unless devices or rules
  still use it: then it stays, and stays in the record, a recipe as a
  description. When the new version is refused, the installed one stays as
  it was.
- **Removing** (`DELETE /marketplace/items/{id}`) takes the descriptions
  out of the module, the recipe out of the request's home and the card out
  of the installation, whether a screen shows it or not, then deletes
  the record. It needs no catalogue, so an item the catalogue no longer
  lists (`not_installable: unlisted`) can be removed. What a person removed
  by hand already counts as removed. Nothing is removed (`409 in_use`) while
  devices use one of the descriptions and no built-in one stands behind it,
  or rules were made from the recipe; nor (`409 changed_since`) when one
  was changed since it was installed, which then leaves the record, so that
  removing again takes the rest. Descriptions are removed through the
  module's conversation, so the module is turned on when it is off
  (`503 module_unavailable`, `409 safe_mode`); a recipe needs the right to
  configure the request's home (`403 forbidden`).
- **An app from its link.** An app that is in no list is installed from its
  GitHub repository ([apps](apps.md#installing-an-app)), whose address a
  person pastes.
  - `POST /marketplace/link` with the `address` reads the repository's
    newest release, checks its file as an install does and saves nothing.
    It answers the app as an `item` under the label `unlisted`, with the
    `preview` of its version. For an app the catalogue lists, `listed` is
    true, `item` is the list's and there is no `preview`: it is installed
    from the list.
  - `POST /marketplace/link/install` with the `address`, the `version` and
    the `sha256` the look answered installs that version, or updates to it,
    and answers the item.
  - An installed one stays in the list of `GET /marketplace` with
    `not_installable: unlisted`. The core never looks for its new versions
    by itself: the page looks at its repository again when the person asks,
    and `preview.version` is then compared with `preview.installed`.
  - Refused: `422 invalid` at `/address` for an address that names no
    repository on GitHub; `404 not_found` for no such public repository, or
    one with no release of an app; `503 service_unavailable` when GitHub
    cannot be reached or was asked too often; `409 owner_changed`; `409
    withdrawn` for what the catalogue blocks or withdrew; `409
    item_changed` when the newest release is another one than was shown;
    `409 conflict` for an app of the list; `429 limit_reached` past ten
    looks a minute.
- **An app is stopped** when the catalogue withdraws its installed version
  or blocks the app: `installed.stopped` is true, and its module carries
  `app.stopped` with the reason and is not started. Turning it on is `409
  withdrawn`. Its devices and settings stay, and a version that is not
  blocked brings them back. When GitHub gives the app's repository or its
  owner another number than when it was installed, `installed.new_owner` is
  true: no version is taken from there any more, and the installed one goes
  on running.
- **An app among the modules** carries `Module.app`: the `item` it came
  as, the `label` it had when it was installed, with its `author`, or the
  repository in `from`, and `stopped`. Its `name` and `brands` are its
  author's text, so a client draws the label before them.
- **`share_app_address`** is the address of the form on GitHub with which an
  author gives the marketplace an app's repository, once. The app opens it.
- **Withdrawn versions.** A version the catalogue withdrew is never
  installed. When the installed version is withdrawn, `installed.withdrawn`
  carries the reason and the page warns; the core says so in its log once
  and keeps the withdrawal in the item's record. From then on the warning
  stays until that version is replaced or removed: a catalogue read later
  that leaves the entry out, an old one served again among them, does not
  end it. `offered` is then the newest version that was not
  withdrawn, which may be an earlier one: it is installed with `POST
  …/install`, not offered as an update.
- **The record of changes** has an entry for each:
  `marketplace_item.installed`, `marketplace_item.updated`,
  `marketplace_item.removed`, with the item's name and version. They are
  not undone from the record; the page removes an item or installs another
  version.
- **Sharing** (`POST /marketplace/share` with `kind` and `id`) checks a device description under "Yours",
  a recipe of the request's home or a card of the installation's own
  (`my_home.<id>`), or with `kind` `page` the `document` of a
  [shared page](pages.md) the browser made, as the marketplace's check takes it,
  and answers the one file a person shares, `file` (`name`, `text`,
  `sha256`, `bytes`), the item it becomes (`item.name`), what the marketplace would refuse (`refused`) and what only
  looks like a secret, a private address or a person's data (`marked`, at
  most 100; `more` when there were more), each a code with its place
  ([marketplace](marketplace.md#sharing-from-the-app)). With nothing
  refused, `open` is the address of the marketplace's form on GitHub with
  the item's name, the file's name and its text filled in; `carries_text`
  is false when the text did not fit, and the person pastes it there. What is checked is what the home stores: a description is
  read and checked by the module for described devices, which is started
  for the look and stopped again when it is off, as for a preview, one
  request at a time beside previews, installs and removals; a
  recipe needs the right to configure the request's home (`403
  forbidden`). Refused: `422 invalid` at `/id` for an id longer than 100 characters or left out, and at `/document` for a page without one, `404 not_found`, also for a card that is not the installation's own, `409 not_yours` for a
  description that is built in or from the marketplace and for a recipe an
  installed item put in the home, `503 module_unavailable`, `409
  safe_mode`. Nothing is saved, and the home asks for no GitHub name.
- **The mark "from the marketplace"** is the core's alone: it sets it when
  it installs an item. An answer to the module for described devices'
  conversation that carries `marketplace` or `share` is refused (`400
  bad_request`) at `POST /setup/{flow_id}/step`.
- **In a demo** the core fetches nothing: `GET /marketplace` lists the
  catalogue the demo's story brought (`ready`), or answers `state` `demo`
  with no items; every other request here that is not a read is
  `403 not_in_demo`.

| Limit | Value |
|---|---|
| The catalogue | 4 MiB; its host has 20 seconds to answer; its `issued` at most a day ahead of this machine's clock |
| What one description reaches | 48 lines, each name at most 300 characters |
| An item's file that this version installs | 1 MiB, an app's 8 MiB; its host has 30 seconds to answer |
| Files in an item's file | 32 and the manifest; the manifest at most 64 KiB; a path at most 200 bytes |
| A device description | 256 KiB, the module's own limit |
| Items installed | 500 in the installation, all its homes together (`429 limit_reached`, `limit` `installed_items`) |
| Reading the catalogue again | once a minute |
| Looking at an app's link | ten times a minute |
| Sharing | a file of 256 KiB; 100 refusals and 100 marks answered; GitHub's address at most 6,000 characters, else without the file's text |
| One at a time | a read of the catalogue, an install, an update and a removal wait for each other, and the list waits for them |
| Conversations with the module for described devices | one at a time for a request, each ended before the next starts, however many descriptions the item holds: the module keeps 8, a person's among them. One stays open, until the module closes it after 10 minutes, only where a request leaves a description as it found it: when it is refused half-way, and for a description a person changed or removed by hand. Looking at what versions reach uses one conversation for every look, which the core keeps at its form |
| `failure.detail` | 500 characters |
| The host of a catalogue, as a record and a label keep it | 255 characters |
| How long the module for described devices has to start for a look, and to stop after it | 20 seconds each |

## Remote Link

The home's side of HomeSM Remote Link
([remote access](../remote-access/README.md); [the protocol](remote-access-protocol.md)): the home's key, its link to an
account, its tunnels to the relays of its group and its own certificate.
Everything here is for an administrator of the installation (`forbidden`
for anyone else); a demo has no Remote Link (`not_in_demo` for every change).

- **`GET /remote-link`** answers the state (`RemoteLinkState`), which is also the topic
  `remote_link` of the event connection: a subscription is answered with it, and
  it is sent whole whenever it changes. Nothing is polled, by the page or by
  the core.

  | `state` | What it means |
  |---|---|
  | `off` | not linked to an account (`linked` false); or linked and turned off by an administrator (`linked` true, `on` false). `reason` `removed`: the account service no longer knows this home (removed at the account pages, or its licence moved to another machine). `reason` `code_ended`: a link code ran out before the home was linked `reason` `no_service_root`: this program was built without the service root's keys, so it can take no list of Remote Link's keys and cannot use Remote Link; linking and turning the link on are refused with 409 and this reason, linked or not |
  | `linking` | a link code is open: `link` holds the code, the address to open (the page shows it as a QR code too, with `POST /qr`) and when the code ends |
  | `connecting` | linked; no tunnel is open yet: the first ones are being opened, or the home is asking for its first licence token after a start |
  | `certificate` | a tunnel is open and the home is getting its certificate; a visitor's connection is refused until it has arrived |
  | `connected` | the home answers at `address` |
  | `grace` | as `connected`, while a failed payment is retried, until `licence.grace_until` |
  | `ended` | the licence has ended: the tunnels rest; the key, the name and the certificate stay |
  | `not_connected` | linked and on, and no relay lets the home in, or the home holds no licence token to open a tunnel with: `reason` is `no_internet`, `service_unreachable` (no token that is valid, and the account service does not answer or answers with an error), `token_not_accepted` (no token that is valid, and the one the account service sends is one this home does not accept: a wrong clock, another issuer than the account service `--remote-link` names, another home), `relays_unreachable`, `refused` or `outdated` |

  With the state come, where they exist: the home's `name` and `address`,
  the account pages' address (`account`), the hub key's fingerprint
  (`hub_key`), each relay of the home's group with the tunnel to it
  (`relays`: `connecting`, `connected` with `since`, `waiting`, `refused`
  or `leaving`, with the `reason`), the certificate's expiry and when the
  next one is ordered (`certificate.expires`, `renews`, and `error` while
  orders fail), when the licence token ends (`token_expires`), since when
  the account service has not answered a renewal
  (`service_unreachable_since`), the licence as the token says it
  (`licence`), the traffic through the relays this calendar month with
  the licence's fair use (`data`), and what the people of the home should
  know (`notices`): from the relays `fair_use_near` and `fair_use_reached`
  for the month they were said in and `client_outdated`; from the home
  itself `renewal_failing`, once the licence token could not be renewed for
  two days.

- **A renewal that fails** leaves the token the home holds in use until it
  ends. It fails when the account service is not reached, answers with an
  error, or sends a token this home does not accept; the home then asks
  again after 5 minutes, doubling to 6 hours, and never sooner than a minute
  after its last call, whatever the answer was. After two days of it the
  state carries `renewal_failing`, sent the moment the two days are over.

- **Reading the state is opening the page.** When the home is linked and
  on, a `GET /remote-link` makes the core ask the account service for a fresh
  licence token and for its services again, at most once a minute; the
  answer does not wait for it. A payment or a cancellation therefore shows
  the moment someone looks, and within a day otherwise, when the token is
  renewed on its exact daily timer. A read that comes less than a minute
  after the core last asked makes it ask nothing then, and is kept,
  whether the home can connect with what it holds or not: the core asks
  once when that minute is over, however many reads came, and nothing
  when none came. What it learns arrives on the topic `remote_link`, so a page
  that stays open after the licence was ended at the account pages shows
  `ended` without reading again, and one that stays open after a payment
  shows the home connecting, once the account service has the payment. No
  read makes the core ask before a wait the account service named is over
  (its last answer to the call for the token or for the services was `429`
  or `503` with `retry_after_s`): a read after the minute, and a kept read
  inside it, are then answered by one call when the minute and that wait
  are both over, and what it learns arrives on the topic `remote_link`. When the
  call for the token is answered with a wait, the core does not ask for
  the services after it: the read stays kept for the call at the end of
  that wait, which asks for both.
- **`POST /remote-link/link`** starts linking: the core makes the hub key when
  the home has none, asks the account service for a link code and answers
  the state `linking`. It then waits on the account service in one held
  request at a time while the code is open; when the person has linked the
  home at the account pages the state moves on by itself, to `connecting`,
  `certificate` and `connected`. Asked again while a code is open it
  answers the same code. `409 conflict` when the home is linked already;
  `503 service_unavailable` when the account service cannot be reached or
  refuses (with `retry_after_s` when it says how long), and nothing is
  changed then.
- **`DELETE /remote-link/link`** stops linking: the core stops waiting and
  forgets the code.
- **`PATCH /remote-link`** with `{ "on": false }` closes the tunnels at once, so
  the address stops answering; the key, the name, the certificate and the
  licence stay. `{ "on": true }` opens them again. `409 conflict` on a home
  that is not linked.
- **`PATCH /remote-link`** with `{ "post_quantum_only": true }` turns on "From
  outside: post-quantum connections only" (`RemoteLinkState.post_quantum_only`,
  off unless turned on; linked or not; one body may carry `on` as well).
  With it on, a visitor's TLS handshake through the relay agrees the
  hybrid key exchange X25519MLKEM768 or fails, before a request is sent: no
  cookie travels on another connection, no page explains it, and the
  browser shows its own error. Current versions of the large browsers are
  expected to make such connections (HomeSM has not tested them); a browser that lists P-384 before the hybrid gets
  P-384, since the home takes the browser's order, and is refused with the
  switch on. Turning it on signs out every signed-in browser that was
  used from outside on a connection that was not post-quantum
  (`Token.post_quantum` `false`; one never used from outside stays; tool
  tokens stay), and closes every visitor's connection that is not
  post-quantum, an event connection on one too. A request that turns it
  on over such a connection is answered first, with `on` applied when the
  body carries it too; its connection closes after the answer. It protects
  what is recorded of the traffic; the browser's check of the home's
  certificate stays classical. It is kept in `secrets.db` beside the link's
  own documents, and goes into a backup with them.
- **`PATCH /remote-link`** with `{ "paired_apps_only": true }` turns on
  "Through Remote Link: paired apps only" (`RemoteLinkState.paired_apps_only`,
  off unless turned on; linked or not; one body may carry the other switches
  too). With it on, a browser through the relay gets one plain HTML page
  (`403`) that says the home accepts only its paired apps through Remote
  Link, for every request, and nothing else; turning it on closes the
  browsers' connections through the relay that are open, and their event
  connections, once the request under way has had its answer. The app's
  link ([app's link](app-link.md)), which the relay passes the same way, is
  served as before. The tunnel modules (Tailscale, the WireGuard VPN) are
  not covered: they reach the home's own pages as before. A browser trusts
  every public certificate; a paired app trusts only the home's link key
  and the secret it shares with the home. It is kept beside the other
  switch.

## Phones with the app

Phones with the HomeSM app paired to this home, each reaching it through
the app's link ([app's link](app-link.md)), at home and from outside. They
are not the presence module's phones on the Wi-Fi.

- **`GET /phones`** answers the asker's own phones (`Phone`: id, the name
  and model the phone gave, when it was paired, when it last completed a
  link) and their pairing under way, or `null` (`Pairing`: `waiting` while
  the code is shown, `connected` with the phone's name and model and the
  six digits it shows too (`compare`) once a phone used the code, `taken`
  when a second device tried the code and the pairing ended for everyone). It is also the topic `phones` of the event
  connection, sent whole to its person whenever it changes. A phone's
  secrets are never shown.
- **`POST /phones/pairing`** starts a pairing, for a person signed in at a
  browser (a tool's token, an assistant and a phone are `forbidden`), on
  the home network only: a request through the relay or a tunnel module,
  or from an address outside the home network, is `403 home_network_only`.
  The home makes its link key when it has none and opens the link's
  listener (`--link-listen`). The answer (`201`) carries the pairing code,
  one line for `POST /qr`, good once and for 5 minutes, given only here,
  and naming only the home network's address: a phone pairs at home, never
  through the relay. One pairing a person: a new one ends the one before.
  `409 conflict` when the link's listener at home is not open;
  `limit_reached` with `limit` `phones` at 10 phones of a person, 100 of a
  home, or 16 pairings under way.
- **`POST /phones/pairing/confirm`** pairs the phone that used the code to
  the asker and tells the phone its id and the home's addresses (`200`, the
  `Phone`); the page asks first "Does your phone show 123 456?" with
  `compare`, and the person confirms only when the numbers are the same.
  `409` while no phone has used it or after a second device ended it, `404`
  with no pairing. **`DELETE /phones/pairing`** refuses the phone, ends the
  pairing while none has used the code, or closes one a second device
  ended (`204`, also when there was none).
- **`DELETE /phones/{id}`** removes a phone: a person their own, an
  administrator anyone's. Its entry, its secrets and its token are deleted
  and its open links end at once. Removing its token (`DELETE
  /tokens/{id}`, kind `phone`, in the person's list of devices) or its
  person does the same.
- **`POST /phones/advance`** moves a phone's secret forward, on the app's
  link only (`403` anywhere else): the answer is the new generation, sent
  once the new secret is written; `409` on a link whose generation is older
  than the home's newest
  ([app's link, "The secret moves forward"](app-link.md#the-secret-moves-forward)).
- **A phone makes no other credential:** over the app's link a request to
  sign in, to make a token, an assistant's connection, a calendar app
  password or feed, an invitation, a code for another home, another phone's
  pairing, to change the second step, or to set a user name or password
  is `403` (the list: [app's link, "A paired phone"](app-link.md#a-paired-phone)).
- **`POST /remote-link/leave`** takes the home out of its account: the core tells
  the account service, closes the tunnels and erases the hub key, the
  licence token and the certificate with its key. The home is erased here
  whether or not the account service could be told. The installation's id
  stays, so that linking again offers the same home at the account pages.
- **What follows the link.** When the home is linked no more, whether it
  left or the account service no longer knows it, AI assistants may no
  longer connect from away ([AI assistants](#ai-assistants), `away`).
  Linking the home does not let them in: an administrator does. Turning the
  link off and on (`PATCH /remote-link`) changes nothing there: the home
  keeps its name.
- **`System.licence`** (`GET /system`, the topic `system`) is the licence as
  Remote Link last learnt it, for a person who is signed in: `state`
  `none` for a home that is not linked, the token's state and features
  while it holds one, `ended` with no features once the account service
  issues none; `address` is the home's public address while it is linked.
  A request without a sign-in is answered
  `{ "features": [], "state": "none" }` by every home: `GET /system` needs
  no sign-in, and a stranger at a home's public address is not told whether
  the home pays for a service, or until when.
- **Nothing here stops the home.** A failure of the account service, of a
  relay, of the certificate authority or of the network changes this state
  and nothing else.

## A program of the administrator's own

A developer module is a module program of the administrator's own that the
core connects to and never starts
([running](../running.md#a-program-of-your-own-as-a-module);
architecture, A8). It is named when HomeSM starts, on the machine. No
request names one, attaches one that was not named, starts a program or
installs one, and nothing in the marketplace's answers becomes one: an app
from there is started by HomeSM ([above](#the-marketplace)).

- **`Module.developer`** is `true` for such a module, in `GET /modules`,
  `GET /modules/{id}` and the topic `modules`. Its `name` and `version` are
  what the program said in its `hello`, the name cut to 60 characters and
  the version to 32; before the program has connected the name is the id,
  and it stays the id when the program says a name of HomeSM's own. What
  else the program says of itself (`offers`, `setup_flows`, `brands`,
  `detail`) is bounded by the core
  ([module protocol](module-protocol.md#a-developer-module)). It has no
  `memory_cap_bytes`. A client labels the module as the person's own
  program, checked by nobody, with an element of its own before every word
  the program wrote, wherever it shows one: its name, a name people look
  for, the title or a step of a set-up conversation, a network or a radio it
  reports, what a search of its found, what it says of its state. Where a
  client names the module in a sentence of its own it says the module's id,
  not the name the program gave itself. Where it shows the module it says
  that the program can read everything on this machine.
- **`System.developer_mode`** is `true` while one is attached: named at
  the start, turned on, in a HomeSM that is not in the safe mode; and while
  the core is connected to one or looks for one, whatever its switch says.
  It does not follow whether the program answers at the moment. It is
  answered to a person who is signed in (`GET /system` and the topic
  `system`) and never to a request without a sign-in, so that a stranger at
  a home's public address does not learn it. A client says on every page
  that a program of the person's own is attached, and a page that signs a
  person in reads `GET /system` again.
- **`System.developer_refused`** lists, for an administrator of the
  installation, the developer modules that were named and not taken, each
  with its `reason`: `own_id`, `bad_id`, `too_many`, `user` or `folder`. In
  a building a flat's administrator is not told it.
- **Turning on and off, restarting.** `PATCH /modules/{id}` with `enabled`
  and `POST /modules/{id}/restart` are for administrators of the
  installation (`403 forbidden` otherwise). Off ends the connection and
  leaves the program running; on connects to it again. Only that switch
  turns one on: a restart of a module that is off is `409 conflict` and
  connects to nothing, as for every module, and a client turns no developer
  module on for a person who opens another page ("Add a device" turns the
  modules of HomeSM's own on that a way of connecting needs, never one of
  these). In the safe mode a developer module is not connected to: turning
  it on is kept and takes effect when the safe mode is left, and a restart
  is `409 safe_mode`, as for every module.
- **`Module.state` `waiting`** is a developer module's alone: its program
  is away (no socket, a connection refused or one that ended) and the core
  tries again after 5 s, after 30 s and then once a minute, while the
  module is turned on and HomeSM is not in the safe mode. It counts no
  failure in `restarts`. Why it waits is data, `Module.waiting`, present
  only in this state: `{reason, path?, again_s}`, the reason `no_socket`
  (no socket at `path`), `no_answer` (a socket at `path` that refuses the
  connection, or on Windows a pipe that stays busy) or `closed` (the
  program closed the connection), and `again_s` the seconds until HomeSM
  looks again. A client writes its own sentence from it in the person's
  language: "Your program is not running: there is no socket at {path}.",
  "Your program is not running: nothing answers at {path}." or "Your
  program closed the connection.", then "HomeSM looks again in {n} s."
  while the pause is shorter than a minute, and "HomeSM looks again every
  minute." once it is a minute, since the row is not told again while the
  pauses stay a minute.
  Its `detail` says the same in English for other clients, as every
  module's `detail` is: one of three sentences, each followed by `;
  looking again in <N> s`: `your program is not running: no socket at
  <path>`, `your program is not running: nothing answers at <path>` and
  `your program closed the connection`. What the connection's library
  said goes to HomeSM's log, not to `detail` or `waiting`. A program that went away less than a minute after it started
  is looked for at the next of these pauses, not the first. A program that
  answers wrongly is `incompatible`, then `starting` with the reason
  while it is tried again, as any module that failed, and three failures
  within ten minutes leave it `stopped_after_failures`. A client shows
  `waiting` as "Waiting for your program", and raises no alert for it.
- **Its devices** are devices like any other module's: added through its
  set-up conversations, commanded, removed. The core takes from the program
  only that module's own devices, values, events, operations and set-up
  conversations
  ([module protocol](module-protocol.md#a-developer-module)).
- **In a demo** there is none: HomeSM does not start with `--demo` and a
  developer module named.

## A demo

A core started with `--demo` ([running](../running.md#a-public-demo);
architecture, A59) shows a simulated home to everyone. A client learns it
from `System.demo` (`GET /system`, which needs no sign-in, and the `system`
topic) and from `GET /health`, which then also says `"demo": true`. Both
are left out everywhere else.

The home is one of two: made from a **story**, a folder of files beside the
program, or the small home built into the program where there is none. A
story's home has chat to read, people to look as, things to try and a
marketplace to look through; the small one has none of the four.

- **No sign-in.** Every request is a guest's, whatever credential it
  carries: none is read. `GET /session` answers at once, with the demo
  home's first resident as `person` and an administrator's `rights`, so a
  client shows every page and control. The event connection opens the same
  way.
- **Through whose eyes.** In a story's home `System.demo_visitors` lists the
  people a visitor may look as, the one they come as first. The cookie
  `homesm_demo_as=<person id>` names one of them, for the API, the event
  connection and the MCP server; any other value is the first. The answers
  are that person's, by their rights. Hours in their rights (a cleaner's
  Thursday mornings) are judged as at the next moment they open, so that
  there is something to see at any time; what the person may see and do
  stays theirs.
- **The door** stands in front of all of it: who has no pass is answered
  nothing of the demo ([below](#the-door)).
- **While the home is made**, at the first start and whenever the demo starts
  anew, every request to the API, `GET /health` too, the event connection and
  the MCP server is answered `503 service_unavailable` with `retry_after_s`
  2. The web UI's files are served, so that a page that is opened then waits
  by itself. In the home that comes, devices, lists and chats have other
  ids: a page that was open asks `GET /system` once it is connected again,
  finds another `demo_since`, the moment the demo opened, and loads itself
  again.
- **One problem code.** What the demo refuses is answered
  `403 not_in_demo`, before the request reaches its route and whatever the
  guest's rights are:

  | Request | In a demo |
  |---|---|
  | `GET`, `HEAD`, `OPTIONS` | answered, but for `/system/interfaces`, `/system/backups` and below, `/package`, `/export` and below, `/chat/export` and a conversation's `export`: `not_in_demo`; chat's as below |
  | `POST /automation/check` | answered: a check keeps nothing |
  | `POST /automation/moments`, `POST /automation/replay` | in a story's home answered: they keep and send nothing; else `not_in_demo` |
  | `POST /devices/{id}/command`, `POST /places/{id}/command`, `POST /automation/scenes/{id}/run` | in a story's home what a visitor may try, below; else `not_in_demo` |
  | `/chat` and below, `/people/{id}/chat`, whatever the method | in the small home `409 chat_off`; a story's is read, and every change refused with `not_in_demo` |
  | `POST` and `DELETE /mcp/v1` | passed on to the MCP server, which refuses each tool that changes anything ([MCP](mcp.md#in-a-demo)) |
  | every other `POST`, `PUT`, `PATCH`, `DELETE`, on every path | `not_in_demo` |

  A path that names a home (`/homes/{id}/api/…`) is judged as the path it
  stands for. Signing in, signing out and the first run are among what is
  refused.
- **What a visitor may try**, in a story's home. A command passes when the
  device is a simulated one, its part is of one of these kinds, and the
  command is one of these; a group passes when each of its members does, a
  command to a place when each device it reaches does. Everything else is
  `not_in_demo`.

  | | |
  |---|---|
  | Kinds | `light`, `plug`, `switch`, `fan`, `air_purifier`, `air_conditioner`, `humidifier`, `dehumidifier`, `thermostat`, `radiator_valve`, `blind`, `curtain`, `shutter`, `media_player`, `speaker`, `tv`, `coffee_maker`, `vacuum` |
  | `onoff` | `turn_on`, `turn_off`, `toggle` |
  | `level`, `color`, `color_temperature` | `set_level`, `set_color`, `set_color_temperature` |
  | `light_effect` | `set_effect`, `stop_effect` |
  | `window_covering` | `open`, `close`, `stop`, `set_position`, `set_tilt` |
  | `thermostat` | `set_setpoint`, `set_mode` |
  | `fan` | `set_speed` |
  | `media_playback` | `play`, `pause`, `stop`, `next`, `previous` |
  | `volume` | `set_volume`, `mute` |
  | `vacuum` | `start`, `pause`, `return_to_dock` |

  - No text passes: an argument is a number, true or false, a colour, a
    length of time of at most 16 characters, or one of the options the part
    lists. An option the part does not list is `not_in_demo`; any other
    argument that is wrong is answered as everywhere (`invalid`).
  - A scene is run without a body, or with `{}`, and passes when each of its
    settings is for these kinds and capabilities. Its commands are the
    story's own.
  - The person's rights still count: a device they do not see is
    `not_found`, one they may not control `forbidden`.
  - Rules hear what a visitor does as they do in any home, and may run.
  - The home is put back 180 seconds (or what the story says) after the last
    thing that was tried, and at the latest 10 minutes after the first: the
    story's scene for each home that was touched runs, by `system`, and the
    simulated devices go back to what their plans say.
  - What a home itself writes of a command stays a while: its rows in the
    activity, told by a `person` or a `scene`, for 10 minutes; the runs of
    rules it started and the messages those send as in any home.
- **The event connection** takes `sub`, `unsub` and `ping`, none of which
  changes anything, in a demo as in a home. `typing` is passed over. Every
  message counts, and every topic a message names: one address may say 1,500
  of both at once on its connections together, and 50 a second. A connection
  on which more is said is closed with the code 1013 (try again later) and
  the reason `limit_reached`, and the page connects again as after any break.
  Until 100 are there again another connection is not opened (`429
  limit_reached`, `limit` `demo_requests`, with `retry_after_s`), so that a
  page waits longer each time.
- **Chat** is there to read in a story's home, as the person the visitor
  looks as reads it; nothing is written, not even what was read. In the
  small home it is off: every chat route answers `409 chat_off`, and a topic
  of chat is refused with `chat_off` ([chat](#chat-kept-in-homesm)).
- **Modules.** Every module but the simulated one has `available: false`
  (`Module.available`) and stays `stopped`: it cannot be turned on.
- **The marketplace.** The core fetches no catalogue. `GET /marketplace`
  lists the catalogue the story brought, with `state` `ready` and without
  `source`, `official_source`, `apps`, `share_app_address` and `next_read`;
  without one it answers `state` `demo` with no items
  ([above](#the-marketplace)). A client shows the first as the marketplace it
  is, and in the second what it is for. Installing, updating, removing,
  sharing, an app from its link and looking for a new catalogue are refused.
- **Maps.** Tiles come only from where `--demo-map` says
  ([maps](../maps.md#in-a-demo)); without it they answer
  `503 service_unavailable` and `System.maps.drawn` is true. The address
  search answers `503 service_unavailable`. The rain radar lists no pictures:
  `GET /maps/radar` answers `200` with `frames` empty and a `problem`, and
  a picture's address answers `404 not_found`.
- **The machine.** `System.machine.model` is `Linux` (`PC` on Windows),
  whatever the machine is, and `System.safe_mode` is never true. The
  machine's device ([capabilities](capabilities.md#lists-and-this-machine))
  has its parts and readings, the name "This machine", the same `model`
  and no `versions`.
- **Limits**, for all visitors together: 200 event connections, of which one
  address holds 40 at most (`429 limit_reached`, `limit` `connections`: the
  web UI reads the home over HTTP then, says that it is not connected and
  tries again), and 100 requests a second, 1,200 in a burst, to the API, the
  event connection and the MCP server, of which one address has 20 a second
  and 600 in a burst (`429 limit_reached`, `limit` `demo_requests`,
  `retry_after_s`). `/health` and the web UI's files are not counted. Two
  files of `GET /energy/export` are made at once, for whoever asks first (the
  same error for one more). A replay of a rule counts as 100 requests and
  works for 2 s at most (`complete: false` after them).
  Commands have a limit of their own on top, answered
  the same way with the seconds to wait: 20 a second and 80 at once for all
  visitors together, 4 a second and 20 at once for one of them. A command to
  a place or a group, and a scene, counts once for every four devices it
  reaches. None is for the day: who comes late in it may try as much as who
  came first. Visitors are told apart by the connection's address and the
  last address in `X-Forwarded-For`, the one the demo's own proxy added: the
  ones before it are the visitor's to write. The core tells 256 of them apart, and forgets the one who tried
  nothing for longest first; one it forgot begins anew, within the limit of
  all.

### The door

In front of a demo stands a door. A request without a valid **pass** is
answered `403`, whatever its method, its path and its other headers, before
any part of the demo sees it: nothing says whether the address exists.

| Request without a pass | Answer |
|---|---|
| `/robots.txt` | as everywhere |
| `GET` and `HEAD /health` | as in any demo: `status` and `demo`, or `503` while the home is made. Nothing else is said, so that whoever runs the demo can ask whether it lives |
| `/demo/door`, `/demo/door/password` | below |
| `GET` and `HEAD /demo/cities`, in a demo that has a list of cities | as for who has a pass ([below](#the-visitors-city)): the page asks it |
| a page a browser opens (`Sec-Fetch-Mode: navigate`, or `Accept` with `text/html` from a browser that sends no `Sec-Fetch-Mode`), outside `/api`, `/ws` and `/mcp` | the door's own page, at every address alike |
| everything else: `/api`, a WebSocket (which is not opened), `/mcp`, the web UI's files, `OPTIONS` | the error `demo_door` |

- **A known crawler** ([search engines](#search-engines)) gets neither a page
  nor a challenge, and nothing for a pass: every request that says to be one
  is `403 forbidden`, but for `/robots.txt` and `/health`.
- **The page** is one answer with nothing loaded from elsewhere, in the
  first of the browser's languages that HomeSM has (`Accept-Language`), else
  in English. Where it asks for a password it also offers every language
  HomeSM has: the one chosen is kept in the browser, for the page in the
  cookie `homesm_demo_lang` and for the web app, which opens in it. The page
  solves the challenge in the browser, asks for the password where the door wants it,
  hands both in, and loads the address again. It leads to the first website
  the demo was given, where the password is found. Under the password stands
  the language, and under that the visitor's city, where the demo has a list
  ([below](#the-visitors-city)). It needs JavaScript and
  cookies, and says so when they are off.
- **The version** stands under the page's heading: the number of the build
  that runs and the day it was made. Whether it is the newest is said only
  where it is known (`--demo-newest`, [running](../running.md#the-door)): the
  demo itself asks nobody. "Latest version" stands there while the newest
  release is of the build's commit, "Newer version" with its number when it
  is of another one and was made later; nothing when nobody has looked for
  two hours, and in a build with changes that are in no commit.
- **The work.** `GET /demo/door` answers a challenge: 64 characters, valid
  for five minutes and for one answer. Solved, it is `numbers` whole numbers
  below 2^32, each larger than the one before; for each, the SHA-256 of the
  challenge's characters followed by the number as eight lower-case
  hexadecimal digits starts with `zero_bits` zero bits. Eight numbers of 17
  bits are about a million hashes. While many come at once a challenge asks
  for one bit more (from 500 answers in five minutes) or two (from 2,000),
  never more.
- **The answer** is `POST /demo/door`, JSON of at most 4 KiB with
  `challenge`, `numbers` and, where `password` is true, `password`. `204`
  sets the pass, the cookie `homesm_demo_pass`. `403 demo_door` says that the
  challenge is not good (any more): ask for another.
- **The password** is the same for everyone and another every week, by
  itself: two English words and two digits (`maple-lantern-27`), worked out
  from the demo's key and the week. A week begins on Monday, 00:00 UTC; the
  one before is taken for 24 hours more. Upper and lower case, spaces and
  dashes in what is typed do not count. A wrong one is `403 wrong_password`. Six
  wrong tries at once and one a minute after that are let through from one
  address (told apart [as for commands](#a-demo)); one more is `429
  too_many_attempts` with `retry_after_s`, whatever it says. Of all together
  60 at once and one each two seconds are answered `wrong_password`, one more
  `too_many_attempts`: this limit is for wrong ones alone, and the right one
  opens however many strangers guess.
- **The website's question.** A demo can be given websites that show the
  password to their visitors (`--demo-site`, up to four origins). A page of
  one asks `GET /demo/door` for a challenge and hands it in, solved, to `POST
  /demo/door/password` (`challenge` and `numbers`), which answers the
  password and `until`, the next Monday. A page of another site, and a
  request that names none, is refused (`403 demo_site`), and a door without a
  password answers `409 no_password`: the page then leads straight to the
  demo, as it can after `password` `false` in the challenge's answer. From
  one address 10 questions at once and one each 30 seconds are answered; one
  more is `429 too_many_attempts`. All together have no limit, which
  strangers could use up for everyone.
- **Across origins** these two addresses alone answer, to these websites
  alone: `Access-Control-Allow-Origin` with the page's own origin, on a
  refusal too, `Vary: Origin`, and `204` for the `OPTIONS` a browser sends
  first (the address's own method, and `Content-Type` for the password's; for
  ten minutes). Never with credentials: a website learns nothing of a
  visitor's pass.
- **The pass** holds when it ends and a random value, signed; nothing about
  the visitor. Without a password it lasts 12 hours, and no longer than the
  program runs. With one it lasts 7 days, also after a restart, a new
  version and the week's change, and ends when the demo's key is another. An
  event connection ends with the pass it was opened with.
- **A client in a browser** that meets `demo_door` loads its page again: the
  door's page then opens the demo at the same address, by itself where no
  password is asked. An AI assistant and a script cannot pass, in either
  form of the door.

HomeSM started with `--demo-open` has no door, and no address
`/demo/door` ([running](../running.md#the-door)).

### A demo told in another language

A demo is one home for all its visitors, and its story is told in English:
every answer, the event connection and the MCP server say its names,
messages, events and lists in English, whatever language a request asks for.
What they are in other languages the core only hands out, and a client puts
the words in place.

- **Which languages.** `System.demo_texts` names the languages the story
  comes in beside English, and a `version` that is another whenever one of
  the texts is. It is left out where there is no other language, in a demo
  without a story and in every home that is no demo.
- **The texts.** `GET /demo/texts/{language}?v=<version>` answers one
  language, behind the demo's door like everything else. Under the version
  `System` names, a browser keeps it for good (`Cache-Control: private,
  max-age=31536000, immutable`); under another one, or none, it is
  `no-store`. A language the story does not have is `404 not_found`, and a
  home that is no demo has no such address.
- **What is in it**: `format` `1`; `texts`, by each English text the same
  text in this language; and `called`, by a person's name the form that calls
  them, for languages that have one.
- **Blanks.** `{device} is still open.` stands for every text the home makes
  of it while it runs. Both texts have the same blanks, in any order. What
  fills one is a name, a title or a sentence that is itself in `texts`, or a
  number, a time or an amount; `{called}` is filled from `called`.
- **What a client replaces** are words for people alone: names, titles,
  messages, notes. Never an id, an option, a code, an address or a field's
  name; and never half a sentence: a text that is not found whole, in all its
  parts, is shown in English.
- **What a client sends** is English where the core said it in English: the
  document of a rule that goes to `POST /automation/check` has the texts it
  came with.

### The visitor's city

A visitor of a demo can say which city they are in, and a client then shows
the demo's home there: its place on the map, its money and temperatures, its
country's public holidays. The core knows nothing of it: every answer but
this one says London, whoever asks.

- **The list** is `GeoNames`' of places with 15,000 people or more (CC BY
  4.0; the door's page names it), read from the story's folder
  at the start ([running](../running.md#what-a-demo-shows)). `System.demo_cities` is there when
  the demo has it, and says where the home stands in the story: from there a
  client moves what is on the map.
- **A search** is `GET /demo/cities?q=<2 to 60 characters>&lang=<tag>`: at
  most six places whose names begin so, in any language and script the list
  has them in; case, accents, dashes and apostrophes do not count. First a
  place whose name it is, then by the list's own name or the one in the
  language asked for, then by every other name, the largest first each time.
  Each comes with the name it was typed for, so `wien` finds "Wien" and
  `vienna` "Vienna"; with its country's code; and, where another place of its
  country has the same name, with the large city nearest to it (`near`).
- **The home's own city** is `GET /demo/cities?lang=<tag>`: London, by its
  name in the language asked for. The demo is set there until a visitor
  chooses another; nobody's city is guessed.
- **Before the door.** It is answered without a pass, as the door's page asks
  it, with limits of its own beside the demo's: from one address 60 searches
  at once and two a second, from all together 300 and 100. What was
  asked for is neither kept nor logged, and an answer may be kept for a week
  by any cache.
- **What is chosen stays in the browser** (`homesm.demo.city`): it is sent
  with no request.

## Versions

The path carries the major version (`/api/v1`). Adding a resource, an optional
field or a topic does not change it; clients ignore what they do not know.
Removing or changing the meaning of anything does, and the old version is
served alongside the new one for at least a year.
