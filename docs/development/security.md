# The security process

How security problems in HomeSM are found, reported, fixed and announced, and
what every release carries. It runs from the first release. The design that
keeps the system safe is in [architecture.md, "Security"](../architecture.md#security);
the promise to customers is in [vision.md](../vision.md#open-free-at-home-and-what-is-paid).

## Reporting a problem

- **Where:** in private on GitHub, with **Report a vulnerability** on the
  repository's **Security and quality** tab; [`SECURITY.md`](../../SECURITY.md)
  says the same. A `security.txt` on `home-sm.com` and on every
  installation's own pages, which leads there, is designed and not built.
- **Answers:** receipt within two working days; a first assessment within
  seven; a fix date agreed with the reporter.
- **Disclosure:** coordinated. A problem is made public when the fix is
  released, or after 90 days, whichever comes first, unless the reporter and
  the project agree otherwise. Reporters are credited if they wish.

## Handling it

1. **Triage:** confirm the problem; score it with CVSS 4.0; name the versions
   and machines affected.
2. **Fix:** in a private branch, reviewed, with a test that fails before the
   fix.
3. **Release:** a security release for every version still in its support
   period, at the same time.
4. **Announce:** a security advisory with a CVE id, what is affected, what to
   do; shown on every affected installation's Updates page, where HomeSM
   also tells its administrators of the release that fixes it and installs
   it when one of them presses Update
   ([architecture.md, "Updates of HomeSM itself"](../architecture.md#updates-of-homesm-itself)).
5. **Learn:** a short note on how it got in and what check would have caught
   it, added to the checks where possible.

## Reporting duties under the Cyber Resilience Act

From 11 September 2026, HomeSM's manufacturer reports, through ENISA's
single reporting platform to the CSIRT of the member state of its main
establishment:

| What | Early warning | Notification | Final report |
|---|---|---|---|
| An actively exploited vulnerability in HomeSM | within 24 hours of becoming aware of it | within 72 hours | within 14 days after a fix is available |
| A severe incident affecting HomeSM's security | within 24 hours | within 72 hours | within one month |

Users are informed of the problem and of what to do. A named person owns
these reports, with a deputy. The remaining duties of the Act
(the conformity assessment, the technical documentation, the full
vulnerability-handling requirements) apply from 11 December 2027.

## What every release carries

- **A list of every component** (SBOM, CycloneDX): the Rust crates of every
  program and the npm packages of the UI, written by every full run of
  `tools/check.sh` into `out/sbom/`, one list for each crate of the
  workspace and one for the UI. A release does not carry them yet: neither
  `packaging/dist.sh` nor the release workflow puts them among the
  release's files ([releases](release.md#what-is-built-and-what-is-not)).
- **Checksums.** `SHA512SUMS` has the SHA-512 of every file of the release.
  The lists homes read name the files a home installs, with their length and the
  same SHA-512 ([update files](../contracts/update-files.md)). How they are
  written is in [releases](release.md#publishing), and what protects an update
  in [HomeSM's own updates](#homesms-own-updates).
- **Build provenance:** GitHub signs, for every file of a release and for the
  image, which workflow published it from which repository; anyone can check
  it ([CI](ci.md#a-release)). A home does not check it.
- **Reproducible builds:** the pinned builder image, the lock files and the
  pinned toolchain, so a release's programs can be rebuilt and compared. The
  archives around them carry the time they were packed.
- **Checked dependencies:** `cargo deny` refuses a known advisory, a licence
  not on the list, or a source other than crates.io. `npm audit` refuses a
  known advisory of high or critical severity in the npm lock files of the
  web UI and of the contract checks, the build tools included.

## HomeSM's own updates

An update is a program that runs with all of HomeSM's rights, so this is what
an attacker would most want to exchange. HomeSM's updates carry no signature of
ours; what protects one is where it comes from, and what the home does with it.

**What a home checks** ([update files](../contracts/update-files.md#what-a-reader-checks)):

- the list comes over HTTPS from `raw.githubusercontent.com`, from the branch
  `updates` of HomeSM's repository;
- the files it names lie in the releases of the same repository. Both addresses
  are constants of the program: no setting in the app, no API call and no file a
  home fetches changes them. A list that names a file from anywhere else is
  refused whole;
- the file that arrives has the SHA-512 and the length the list names;
- the release is newer than what runs: a home never goes back.

**What the home does.** It tells of the new version, and installs it when an
administrator presses Update. It makes a backup before it restarts into it
([running HomeSM](../running.md#updates-of-homesm)).

**What that stops, and what not:**

| Who | What they can do |
|---|---|
| Someone between the home and the internet | nothing but keep an update away: HTTPS, the checksum |
| Someone who controls HomeSM's repository on GitHub, or an account that may publish there | decide what every home is offered. No check in the home tells such a release from a true one |
| Someone who can start HomeSM with another `--updates` address | they administer the machine already; that home takes files from there too |

So the repository and the accounts behind it are what has to be guarded. `main`
and the tags are protected there and changes come only by pull request with the
checks passed ([its settings](ci.md#the-settings-of-the-repository)); two-step
sign-in is
required of every member of the organisation; and only the release workflow's
last job writes the lists ([publishing](release.md#publishing)). A bad release
is followed by a newer one, which homes hear of within a day.

The container image is pulled by a tag, which is whatever the registry has under
it, and the Android app is installed by a person; both are as trustworthy as
their download, as is a first install of any kind. The Android app also carries
the signature Android asks for, always of the same key, without which it does
not install over the app before it
([Secrets in development](#secrets-in-development)).

## The signing keys

What is signed belongs to Remote Link, and to the Android app
([Secrets in development](#secrets-in-development)).

| Key | Lives | Signs | Who may ask for a signature |
|---|---|---|---|
| The licence keys, a pair named by month: ECDSA P-384 (`lic-ec-2026-11`) and ML-DSA-87 (`lic-ml-2026-11`) | the key service (AWS KMS, in the production account), which cannot export them | licence tokens | the account service |
| The answers keys, a pair named by month: ECDSA P-384 (`ans-ec-2026-11`) and ML-DSA-87 (`ans-ml-2026-11`) | the same key service | the account service's answers a home acts on (`GET /services`) | the account service |
| The service root, a pair named by year: ECDSA P-384 (`root-ec-2027`) and ML-DSA-87 (`root-ml-2027`), with a reserve pair kept offline | the same key service | the list of the licence and answers keys | an operator's tool, never the account service |

- **The key never leaves the key service.** A service asks for a
  signature and receives one; it never holds the key. Every use is logged.
- **The licence and answers keys' public halves** travel in a list signed
  by the service root, whose public halves are built into homes and relays
  and never changed while they run.
  The account service serves that list to anyone and cannot sign one;
  relays and installations keep it, and ask again, at most once a minute,
  when a token or an answer names a key they do not know
  ([the protocol's keys](../contracts/remote-access-protocol.md#keys)).
- **On a developer's machine and in tests** the key service is a key file:
  one the test set-up makes for itself, or a fixture that says "test only"
  in its name and in its text. A program built for tests trusts that key
  and no other. No production key exists outside the key service.

## Support period

A support period is published for each product at the time of sale, and
security updates are free throughout it. The period is set by the product
owner with the legal check; the Act expects at least five years unless the
product is expected to be used for less. Each release states the date until
which it receives security updates.

## What protects connections

Every TLS connection HomeSM makes or answers takes its rules from one crate,
`homesm-tls` (`crates/homesm-tls/src/lib.rs`), by the kind of link; nothing
else names rustls's provider, so a rule changes in one place. The provider
is rustls's `aws-lc-rs` ([dependencies](dependencies.md)), the one with the
**hybrid key exchange** X25519MLKEM768: the classical X25519 and ML-KEM-768
(FIPS 203, a lattice-based key exchange) done together, so that traffic
recorded today opens only to someone who breaks both. A key exchange is how
the two ends agree on the key that encrypts a connection.

| Link | Where | TLS | Key exchange, in order | Cipher suites |
|---|---|---|---|---|
| Own | a link that is ours at both ends: the home and the relay, the home and the account service, the app's link ([below](#what-protects-the-apps-link)) | 1.3 | X25519MLKEM768 | AES-256-GCM, ChaCha20-Poly1305 |
| Visitors | the home's server for visitors through the relay (`crates/homesm-remote-link/src/visitor.rs`) | 1.3 | X25519MLKEM768, P-384 | AES-256-GCM, ChaCha20-Poly1305 |
| Visitors, strict | the same, with "From outside: post-quantum connections only" on | 1.3 | X25519MLKEM768 | AES-256-GCM, ChaCha20-Poly1305 |
| Outside | a client to the internet: Remote Link's connector gateway to a home (whose server is the one for visitors), vendors' clouds (the shared HTTPS client of `homesm-modkit`, Tuya, LG ThinQ), the update host, e-mail, the certificate authority, outside MQTT brokers; a server anything may reach: the MQTT broker, the answer to the certificate authority's check of the home's name | 1.2, 1.3 | the provider's, X25519MLKEM768 first, then X25519, P-256, P-384 | the provider's |
| Device | a client to a device on the home network: cameras, TVs, Hue Bridges, printers, Cast devices, SMLIGHT devices, described devices, the machines `homesm_modkit::local` reaches | 1.2, 1.3 | X25519, P-256, P-384: no hybrid | the provider's |

- **Devices are offered no hybrid.** It makes the first message of a
  connection larger, and old device software can fail on it. The seven
  crates that pin a device's certificate keep their own check of it and take
  the signature algorithms from `homesm-tls`.
- **The shared HTTPS client decides by address.** A server it connects to
  at an address on the home network (loopback, the private IPv4 ranges,
  link-local addresses, unique local IPv6 but Tailscale's) gets the Device
  link's key exchanges, without the hybrid; any other the Outside link's.
  It is decided by the address actually connected to, never by the name.
  A module may also name hosts on the internet whose servers cannot take
  the hybrid's larger first message (`Client::classical`); their
  certificates are checked against the roots as any other's. No module
  names one.
- **A visitor never rests on a 256-bit curve alone.** A browser that offers
  neither the hybrid nor P-384 is refused. rustls takes the key exchange
  in the client's order of the groups it lists, not the server's: a
  browser that lists the hybrid first and sends a key share for P-384
  alone is asked again (a HelloRetryRequest) and agrees the hybrid; one
  that lists P-384 before the hybrid agrees P-384
  (`crates/homesm-tls/tests/links.rs`). A connection on P-384 can be opened
  later by whoever recorded it once P-384 falls.
- **Each session says whether it is post-quantum.** Where a visitor's TLS
  ends, the agreed group is read once the handshake is done; the request
  carries it to where it is authenticated, and the token keeps the weakest:
  false from the first use from outside on a connection that was not
  post-quantum until the token ends (written at once), true while every
  such use was. The lists of a person's signed-in devices and tokens say
  it ([API](../contracts/api.md#signing-in-and-rights)).
- **The switch "From outside: post-quantum connections only"**, off by
  default ([API](../contracts/api.md#remote-link)): with it on, any other
  connection fails in its handshake, before a request and its cookie are
  sent. Turned on, it ends every signed-in browser's session ever used
  from outside on another connection, and closes such connections that are
  open, their event connections too, once the request that turned it on
  has had its answer. Tool tokens stay.
- **What stays classical.** The home's certificate and every browser's
  check of it: no public authority issues post-quantum certificates. The
  key exchange protects what is recorded of the traffic; an attacker who
  can break the certificate's key at once can stand in the middle with or
  without it. At home HomeSM serves plain HTTP, and the home network is
  trusted.
- **A rule that cannot be met fails.** A configuration that cannot be made
  is an error; nothing falls back to a weaker rule.

## What protects the app's link

A phone with the HomeSM app reaches its home through one link, the same at
home and from outside ([app's link](../contracts/app-link.md)): TLS with the
Own rules to the home's link key, which the phone pins, and inside it the
Noise protocol `Noise_NNpsk0_25519_ChaChaPoly_SHA512`, keyed with a secret
of 256 bits that the phone and the home share from pairing and bound to the
TLS connection by its exporter value. A connection holds while either the
classical key exchange, ML-KEM or the shared secret holds; the shared
secret rests on hashes and a symmetric cipher alone.

- **What pairing trusts.** The code carries the link key's fingerprint and
  a secret that is good once for 5 minutes, and is taken at the link's
  listener at home only, never through the relay; the page that shows it
  travels in clear on the home network. Someone who can **read** the home
  network cannot pair unnoticed: the phone and the page each show six
  digits derived from that pairing connection's Noise handshake, so a
  device of theirs shows other numbers than the owner's phone, and a second
  device on a claimed code ends the pairing for everyone and the page says
  so. Someone who can **change** the home network's traffic still can pair
  a device of their own, since the page and its numbers travel in clear
  too. The phone's first secret is derived from the code's secret and the
  pairing connection's exporter value, never sent. The code's secret is
  held in memory only and wiped when the pairing ends, on every way out of
  it. A phone's name and model are letters, digits, spaces and common
  punctuation only, so nothing hides in what the page shows.
- **Someone in the middle fails.** A TLS connection ended in the middle and
  opened again to the home has another exporter value on each side, so the
  inside layer fails even with a certificate that passes the pin. A first
  message recorded and sent again fails the same way.
- **The secret moves forward** from the secret and that day's connection,
  when the phone asks (it asks once a day; the home accepts a move at any
  time, one at a time, only from its newest generation): a secret taken
  from a phone or a home later does not open links recorded under the
  secrets it replaced; those recorded under the taken secret itself it
  opens. The
  home answers only once the new secret is written, and keeps the one
  before until the phone completed a link with the new one.
- **A phone is a credential, and makes no other.** It acts with its
  person's rights; it may not sign in, make a token, an assistant's
  connection, a calendar password or feed, an invitation, a code for
  another home or another phone, nor change a password or the second step
  ([app's link](../contracts/app-link.md#a-paired-phone)); a cookie or
  bearer token sent over a link is read nowhere. Removing it (in Settings ›
  Phones, the person's list of devices, or with its person) ends its links
  at once.
- **Failures are counted by where they come from.** 5 failed inside
  handshakes of one phone or code from one source within a minute close
  that source for it; a stranger failing on a phone's id does not shut out
  its owner. 60 from all sources together close it for everyone, as a
  second line. Handshakes have pools of their own at home and through the
  relay, of which one source takes at most a quarter; the first line must
  come within 2 seconds; a phone holds at most 8 links.
- **What is kept,** in `secrets.db` and out of every backup: the link key,
  and each phone's secret and the one before it. Secrets are compared in
  constant time, never logged, and wiped where they are dropped. After a
  restore on the same machine, the folder kept from before it still holds
  them until it is removed.
- **What the relay sees.** The ALPN name is in clear: the relay can tell a
  phone's link from a browser's connection, not what either carries.
- **"Through Remote Link: paired apps only"**, Remote Link's switch, off by
  default: a browser through the relay gets one plain page and the ones
  connected are closed; the link is served as before. The tunnel modules
  are not covered. A browser trusts every public certificate; a paired app
  only this home.
- **Nobody outside has reviewed it.** The inside layer, its binding to TLS,
  pairing and the moves of the secret are HomeSM's own composition of
  standard pieces. The pieces are tested against published vectors (the
  cacophony vector of the Noise protocol), a second implementation (`snow`
  in both roles; OpenSSL through Node.js for every HKDF derivation), and by
  tests that take each check away: without the exporter value in the
  prologue the tests of a connection ended in the middle and of a replayed
  first message fail; without the secret as the key the test of a wrong
  secret fails; without the pin the test of another certificate fails;
  without the length check of the first message (and the payload check
  behind it) the test of a first message with a payload fails; with an end
  inside a message taken as a clean end, its test fails.

## What protects signing in

The design is in [architecture.md, "Access"](../architecture.md#access) and
the [API](../contracts/api.md#signing-in-and-rights); these are the parts a
review and a report about sign-in start from.

- **Attempts.** Five failures per user name and per network within 15
  minutes, wrong passwords and wrong second-step codes counted together,
  then a wait of 30 s that doubles up to 15 minutes. A right password with
  a missing code is not a failure; the count starts again only when
  everything was right, so a code cannot be guessed between passwords.
  A network is an IPv4 address (an IPv4-mapped IPv6 address as the IPv4
  address it carries) or the first 64 bits of an IPv6 address, the least a
  provider gives one customer, so that a customer's many addresses count
  as one; that holds for the address a relay names and on the home's own
  network too, where a device takes as many addresses of its /64 as it
  likes, so the devices of a household that reach the home over IPv6 share
  one count. The counts are kept in tables of their own, each with a limit:
  the user names of the installation's people, which nothing else pushes
  out (at most 1,000, twice the people with a sign-in an installation
  has); names it does not have, counted and held up as real ones are but
  kept only as a keyed hash, at most 1,000; networks, at most 1,000. A new
  entry in a full table clears the entries whose 15 minutes have passed,
  then lets the oldest go, never the whole table, so a flood of addresses
  or made-up names cannot free the count of the user being guessed
  ([architecture.md, A83](../architecture.md#the-main-decisions)). An
  unknown user name is answered as a wrong password is, after the same
  Argon2id work, and the activity log names a failed sign-in's user name
  only when it is one of the installation's. What the limit leaves: after
  more than 1,000 made-up names within 15 minutes the oldest of them are
  let go while real names stay, so a made-up name's wait can end before a
  real name's would, which tells the two apart; and a user's count holds
  wherever an attempt comes from, so a stranger who knows a user name can
  keep it waiting, at home too.
- **One password's work at a time.** Argon2id takes 8 MiB each time, and
  all of the core's work with it goes through one gate
  (`access::Passwords`): signing in, the current password asked again, a
  password or a wall panel's PIN set or tried, the first run and an
  invitation accepted. One is worked at a time, on a thread of its own, so
  strangers can neither fill the memory nor hold the core's own thread.
  The others wait in the order they came, at most 10 s, one from each
  address (each person, for those signed in): 8 of the household (the
  home's own network and whoever is signed in) and 8 from elsewhere, in
  places apart, so a flood from outside keeps no one at home from signing
  in. One without a place is answered `429 too_many_attempts` with
  `retry_after_s` 2. The attempt counts are looked at again when the turn
  comes and written before it ends, the second step's code included, so
  attempts sent at once are counted one by one. What it leaves: a flood
  from more than 8 networks keeps someone who signs in from outside asking
  again.
- **The second step** is TOTP of RFC 6238 (HMAC-SHA1 from RustCrypto, six
  digits, 30 s), with the step before and after accepted and each code
  taken once. Its secret (160 bits) lives in `secrets.db`, readable only by
  the core's user, never in `home.db`, in the record of changes or in a log;
  recovery codes (60 bits each) are stored as SHA-256 hashes. A backup holds
  `secrets.db` as it holds the radios' keys. Setting it up and turning off
  one's own need a signed-in browser and the password; an administrator
  turns off someone else's from a signed-in browser, recorded with their
  name. A tool's token can do neither.
- **A token makes no credential.** A tool's token, whatever its rights,
  makes no other token, no assistant's connection, no calendar app password
  or feed, no code or invitation, no person who signs in and no password:
  a token that may only see could otherwise make itself one that
  administers, and a token taken from a tool would leave one behind that
  outlives it. Each of these handlers asks for a signed-in browser first
  (`need_session`, `crates/homesm-core/src/api.rs`).
- **A new password ends the other sessions.** The rows of the person's
  signed-in browsers are deleted before the new hash is written, all but
  the one that asks, and their open event connections end: a
  cookie taken before the change, or made by whoever knew the old password,
  is worth nothing after it. Tools' tokens, phones, assistants, app
  passwords and links between homes stay, so after a break-in they are
  looked through and ended one by one.
- **A webhook's address is its secret**, and anyone who has it runs the
  rules that wait for it, without signing in. So its id is read only by who
  may change automations: everyone else (a guest, a tool's token, a home
  that shows this one, an AI assistant but in its own drafts) reads
  `hidden` in its place (`automation::without_webhooks`), and no trace
  holds it. `hidden` is no webhook's id: a draft copied from what an
  assistant read is refused, not stored with an address everyone knows.
- **Hours and the home network** are checked where a session or token
  becomes a person, on every request, on the command path and on the event
  connection, and the reason is said only after the password is right.
- **Addresses** are the connection's own. No header that names another
  address (`X-Forwarded-For`, `Forwarded`, `X-Real-IP`) is read: anyone can
  send one. A reverse proxy of one's own in front of HomeSM makes every
  request come from the proxy, so the home network rule then admits
  whatever the proxy admits. The one exception is turned on by an
  administrator of the installation: the last address of `X-Forwarded-For`
  on a connection from this machine (`beside.rs`,
  [Behind a web server](../contracts/api.md#behind-a-web-server)).
- **A tunnel module's visitors** (Tailscale, the WireGuard VPN) come
  through the tunnel door, whose PROXY line names their address: they are
  never at home, whatever it is. The AI connection answers them as near
  only when that address is of the tunnel's own network (private,
  link-local, `100.64.0.0/10`, unique-local IPv6; never loopback, which no
  visitor through a tunnel is); a public one came from the internet
  through the far end of the tunnel and is refused, as OAuth is not
  offered through a door
  ([API](../contracts/api.md#hours-and-the-home-network)). The core can
  judge only the address named: a far end that forwards a port and
  rewrites the visitor's source to its own tunnel address (masquerading)
  makes an internet visitor near, for whom a token made in Settings then
  works.
- **A page of another address opens no event connection from outside.** The
  homes' names share one domain, and until it is in the Public Suffix List
  a browser takes them for one site, whose pages it sends every home's
  cookie with (`SameSite=Strict` does not hold between them). A request of
  another page reads no answer and changes nothing (no CORS is granted, a
  change needs the `X-Requested-With` header), but a WebSocket is under
  neither rule, so through the relay the core compares its `Origin` with
  `Host` (`ws::OwnPage`), for a linked home's event connection too. The
  app's link carries no cookie, and what is no browser sends no `Origin`.
- **A request's head within 30 s.** On the home's listener and through the
  tunnel door a request's line and headers must be whole 30 s after the
  connection was taken (not after its first byte), and on a kept-alive
  connection 30 s after the previous answer was flushed; then the
  connection is closed. A visitor who sends one byte and holds the
  connection, a byte now and then, or nothing at all, keeps it no longer
  ([API](../contracts/api.md#conventions)).
- **A request's body may not pause for 30 s.** On the home's listener,
  through the tunnel door and through the relay, with one time for all
  three, a request whose body sends nothing for 30 s is given up, answered
  `408 body_stopped` (OAuth's addresses `400 invalid_request`, as their
  RFCs have it) and its connection closed, and an upload's partial file is
  removed. A visitor whose head is whole and who then holds the body
  keeps the connection no longer. What it leaves: a body that keeps coming,
  however slowly, keeps its connection while it comes, within its size limit
  (1 MiB for JSON, 16 KiB of it before any sign-in, 64 KiB for a webhook
  and the MCP endpoint, 536 KiB for a picture of chat, 2 GiB for a package to bring in, half of what the disk
  has free for a backup), since the time is each
  pause's, not the whole body's
  ([API](../contracts/api.md#conventions)). Anyone can do so where a body is
  read before any sign-in: signing in, the first run, joining a home with a
  code, a webhook's address (whatever the id), OAuth's token, revocation and
  registration addresses, and the MCP endpoint from an address it answers;
  every other request is refused before its body is read.
- **256 connections at once** on the home's listener, and as many through
  the tunnel door (`serving::MAX_CONNECTIONS`), beside the places that wait
  for a PROXY line or for the server (64 each); the relay holds at most 64
  visitors' connections, 24 from one address
  (`homesm_remote_link::limits`). A connection beyond waits in the system's
  queue and is answered when one ends, and event connections, which only a
  signed-in person opens, are counted on their own. So whoever holds
  connections without signing in takes a bounded part of the memory: for
  each a head of at most 64 KiB (`431` past it) for 30 s, or a body of at
  most 16 KiB, a webhook's 64 KiB. What it leaves: a device on
  the home's network that holds all 256 and opens them again as they end
  keeps the others waiting while it does.
- **A visitor cannot hold the core's stop.** A request still open 5 s after
  the stop was asked, on the home's listener or through the tunnel door, is
  cut off, and event connections are closed at once, so the modules are
  stopped and the home is saved
  ([API](../contracts/api.md#conventions)).
- **Tests** check the second step against the test vectors of RFC 6238 and
  RFC 4226, refusals from addresses away from home with such headers set,
  and the limits under a flood: 5,000 failures from 5,000 networks with
  made-up names leave the user being guessed waiting and every table
  within its limit, 10,000 addresses of one /64 count as one (of the
  home's network too), an IPv4-mapped address as its IPv4 address
  (`crates/homesm-core/src/access.rs`, `src/api/tests.rs`).

## What protects a public demo

A demo ([running](../running.md#a-public-demo), architecture A59) holds a
made-up home and no one's data. What is protected is the server it runs on,
its traffic, and in a preview the demo itself. The door
(`crates/homesm-core/src/demo/door.rs`; [the rules](../contracts/api.md#the-door))
is the first thing a request meets.

- **Closed unless named.** The layer stands outside the core's whole
  service, so a route is closed by being there; a test sends every address
  of the API contract, every page of the app and its files without a pass.
  Two addresses are open beside the door's own: `/robots.txt`, and the
  health address, whose answer is that a demo lives; and a third in a demo
  that has a list of cities, its search (`demo/cities.rs`), which reads that
  list and nothing of the home. It has limits of its own, so that a flood of
  searches takes nothing from the demo's visitors, takes at most 60
  characters, and neither keeps nor logs what was typed; a proxy in front that
  logs addresses would, so it leaves out what follows the `?`. Whoever names itself a
  crawler of the list ([search engines](../contracts/api.md#search-engines))
  is refused before that, also with a pass.
- **Challenges and passes** are signed with HMAC-SHA256 (192 bits kept),
  each with its own key: neither is taken for the other, and a changed bit
  makes both worthless. A challenge counts for five minutes and once. The
  used ones are kept until they are too old, at most 4,096; past that the
  oldest go, and every challenge as old as those is refused with them, so a
  flood cannot make one count twice.
- **The keys.** The challenges' key is random at every start. The passes'
  is too in a public demo. In a preview the demo is given one random key of
  at least 256 bits as a file, never logged; the passes' key and each week's
  password are HMACs with it over a label of their own (`demo/door/password.rs`),
  so passes outlive a restart, and from a password nothing is learned of the
  key or of another week's. Who has the file can make every one of them.
- **The password keeps automatic visitors out; it is no secret between
  people.** The demo's website shows it to whoever asks, after the door's
  work, and a person, or a program that steers a real browser, gets it as any
  visitor does. It stands in no page, no build and no text that a crawler
  reads. It is one of about 47 million (two of 723 words, 90 numbers), and
  another every Monday. A try costs a solved challenge first and is compared
  in constant time, and only a wrong one counts: six at once and one a minute
  for an address, whose next try is not compared at all. All together have 60
  wrong ones at once and one each two seconds; past that a wrong one is told
  to wait, and the right one still opens, so that nobody's guesses lock out
  who has it. Whoever has many addresses can therefore guess more, for the
  work each time; where a website shows the password, asking for it takes the
  same work once. An address is what the proxy in front named last in
  `X-Forwarded-For`, beside the connection's own; 256 are told apart, and one
  that was forgotten begins anew.
- **The words** (`demo/door/words.txt`) are plain English ones of 3 to 8
  letters: none begins another or is one letter away from it, and none is
  rude, a brand or a person. A test holds what a program can tell of this.
  Changing the list changes the password of the week it is released in.
- **Other sites' pages.** Two addresses answer across origins, the
  challenge's and the password's, only for the origins given with
  `--demo-site`, compared as a whole; every other address, and every other
  origin, gets no `Access-Control-Allow-Origin`, and a question for the
  password without such an `Origin` is refused. Credentials are never
  allowed, so a website's page is told nothing by a visitor's pass, and it
  cannot open the door in a visitor's place. A program can send any `Origin`:
  what it meets then is the work and the limit, ten questions at once and one
  each 30 seconds for an address. All together have none: strangers could use
  it up, and it would keep nothing from them.
- **The page** runs its own two blocks of script and style, named by their
  SHA-256 in its `Content-Security-Policy`, and nothing else; it cannot be
  framed, connects only to its own address, and is never kept in a cache.
- **What one address can take** behind the door is a part of what there is
  (`demo.rs`), so that a few scripts leave the demo to everyone else: 40 of
  the 200 event connections, and 20 of the 100 requests a second (600 of
  1,200 in a burst). The health address takes nothing from the visitors, and
  they cannot keep a service manager from its answer. A place is taken before a connection is opened,
  so many asked for at once pass no more than one by one. What is said on
  them counts too, message by message and topic by topic, since each topic
  subscribed is answered with all it holds: 1,500 at once and 50 a second for
  an address, and none for all together, by which strangers could end
  everyone's connections. The parts fit a family or an office behind one
  address. The energy's hours as a file (`energy/export.rs`) hold a thread
  while their reader is slow, so two are made at once, and a reader that
  takes nothing for 30 s is given up. A replay of a rule works for 2 s at
  most and counts as 100 of its address's requests.
- **What it leaves.** Whoever runs a real browser by script passes the
  public door, and so does a program written for it: a million hashes take
  such a program milliseconds. The door makes reading in bulk dearer and
  turns away what does not run a page. The limits behind it hold for those
  who pass: requests a second for all visitors and for one address, and what
  an edge in front allows one address. A pass can be handed on; it opens what its owner sees.

## What protects links between homes

Multihome links one home to another ([API, "Several homes"](../contracts/api.md#several-homes));
these are the parts a review of it starts from (`crates/homesm-core/src/homes/`).

- **The code** that adds a home to someone's Multihome is made by an
  administrator of that home from a signed-in browser, for one of its
  people. It is twelve characters of Crockford's base 32 (60 bits), shown
  once, kept only as a SHA-256 hash in memory (a restart forgets every code),
  good for one use within 15 minutes, at most 10 at a time. Wrong codes are
  counted per network, as sign-ins count one, and for all networks
  together: 5 within 15 minutes,
  then a wait of 30 s that doubles up to 15 minutes, so guesses spread over
  many addresses are bounded too. A code for this home itself is refused.
- **Adding a home** makes this core send requests to an address the person
  gives, on the home network too, and say whether something answered. So it
  is refused from away (through Remote Link or a tunnel's door) and to a
  person whose rights hold only at some hours, as linking a calendar is
  (`home_add`).
- **The link** a code makes is a token of kind `home_link` in the issuing
  home, stored as a SHA-256 hash like every token, shown once to the core
  that redeemed the code. That core keeps the secret in its `secrets.db`
  (readable only by its user), never in `home.db`, a log or the record of
  changes, and gives it to the module `homes` in memory only.
- **What a link may never do:** configure or administer the home that
  issued it. Its rights are its person's narrowed to seeing and controlling
  (the right for protected kinds as the person has it), worked out again on
  every request, so they follow the person's rights there as they change;
  and an allow-list of requests lets it read (not tokens, backups, the
  record of changes or that home's own links and codes) and send commands
  only. It makes no token, code or link, so it cannot outlive its
  withdrawal. The person's hours apply to it; a person whose rights allow
  only the home's network gets no link, because the address a link arrives
  from is another core's, never a person at home.
- **Withdrawal takes effect at once:** cutting a link in the issuing home
  removes its token; its next request is refused (`401`, which the holding
  core shows as "withdrawn"), and its open event connections are told and
  closed immediately, as when a session ends. Withdrawing it in the holding
  home removes the record and its token, closes the proxied connections and
  the module's connection, and tells the issuing home to cut it; if that
  home cannot be reached then, its administrator cuts it there.
- **The proxy** serves only the person who holds the link, with Multihome
  on, from a signed-in browser (cookie, `SameSite=Strict`, and the
  `X-Requested-With` header on changes); it passes on a fixed set of
  request headers (never the cookie or another authorization) and of answer
  headers, adds `Content-Security-Policy: default-src 'none'; sandbox` to
  every answer (the other home chooses its content and type, so opened as a
  page it runs nothing in this home's name), refuses paths with `.` or `..`
  segments, and bounds every link:
  8 requests at once, 300 a minute, 1 MiB requests, 4 MiB answers, 30 s,
  4 event connections of 1 MiB frames, 20 links each way.
- **On the wire:** a link travels over plain HTTP, as a browser does at
  home: on the home network or a VPN the person chose. A link over the
  internet waits for HomeSM Remote Link's relay, which carries it encrypted
  ([remote access](../remote-access/README.md)).
- **Devices across homes** are this home's devices: this home's rights
  decide who here may use one, and the other home decides what the link
  may do there. Showing one needs the right to configure this home.
- **Tests** cover codes (one use, lifetime, wrong codes counted), the
  narrowed rights and the allow-list, a link's refusals there, withdrawal
  from both sides closing event connections at once, and a person without
  Multihome seeing none of it (`src/homes/tests.rs`).

## What protects presence

Who is home says when a home is empty and when a person is out, so it is
treated as a person's data ([API, "People and
presence"](../contracts/api.md#people-and-presence), A39); these are the
parts a review starts from (`crates/homesm-core/src/presence.rs`).

- **Who sees it.** Whether a person is home, asleep and since when is seen
  by the person, administrators, and the people who live here while the
  person shares it with the household; a visitor sees only themselves and no
  household. What decided it, a pending leave, the history and `active` are
  the person's and the administrators'. A person hidden from the household
  is counted in it but not named. The rule is in one place
  (`presence::seen`), used by `GET /people`, `GET /presence`, the topic
  `presence` (worked out for each connection's person) and MCP's
  `read_presence`.
- **A person's sources are theirs.** A phone or a tag that is someone's
  source is, for anyone but that person and administrators, not in the
  home: the right for it is none on every path (`Model::right_of`: the API,
  the event connection's devices, values and activity, commands, MCP,
  notification channels, the home's summary). Otherwise its `present`
  history would tell anyone who sees the home when that person comes and
  goes. A device is the source of one person at most.
- **Tracking is the person's.** A person who signs in turns their own
  tracking off and on; an administrator may turn it off (an installer's
  account, a wall tablet's) and on again, but not on again once the person
  turned it off (`409 presence_off`, `tracking_off_by: person`). Off, the
  person's state is deleted and nothing about them is written. Setting
  someone's presence by hand is the person's, an administrator's or a tool
  acting for the person; the activity log records who did it.
- **History** is the activity log's, kept as long as history (10 days by
  default) and deleted with its week; the person or an administrator
  deletes it from every week at once, and removing a person deletes it. No
  coordinates or places on a map are ever stored; our phone app will send
  only "arrived" and "left".
- **An arrival is not proof of who stands at the door.** A phone's address
  on the Wi-Fi can be copied and a tag can be taken. In a run whose cause
  began with an arrival (its trigger, a routine it ran, or a rule started by
  a change it made), a command that unlocks a lock, disarms an alarm panel
  or opens a garage door or a gate is held by the core and sent only after
  the arriving person answers "Unlock" on a notification within 2 minutes;
  otherwise it ends `failed` with `not_confirmed` and nothing is sent. A
  rule whose arrival trigger names only people who cannot confirm (no
  sign-in) is refused when it is saved. Locking and arming need nothing.
- **The browser never sets presence.** `Session.home_network` only lets the
  home screen ask "Are you home?"; a tunnel module (Tailscale, the
  WireGuard VPN) and the relay count as away.
- **Tests** cover who sees what, a phone that is its person's, tracking
  that only the person turns on again, the combination of hand and sources,
  and deleting history (`src/presence/tests.rs`); the confirmation's output
  and the check that refuses a rule nobody can confirm
  (`crates/homesm-rules/tests/runs.rs`).

## What protects chat

Chat is the household's talk, kept on the hub
([architecture.md, "Chat"](../architecture.md#chat),
[API](../contracts/api.md#chat-kept-in-homesm), A95 to A100); these are the
parts a review of it starts from.

- **One function decides every chat action:** may this person do this in
  this conversation now. Requests, the event connection, the rules' check
  and engine and saved files all use it, and nothing reaches chat around
  it. It is built on the access check that exists, so a person's
  hours, the home network only and an ended session close chat as they
  close everything else. Its table of tests: a child; a child who is in one
  more group; a guest; a visitor; out of hours; a removed person; a message
  and an answer sent as written at a wall panel; a building's operator; a
  vacant flat. Each row is run against every route, topic and rule path.
- **Who reads what.** Nobody reads, through HomeSM, a conversation they are
  not a member of: not a home's administrators, not the installation's,
  not a building's operator, not a tool's token, not an AI connection.
  Administrators see that conversations exist only where they are members,
  and an operator sees nothing of a flat's chat, not even numbers. Asking
  for a conversation one is not in answers `not_member`. Chat takes a
  person's session only: a token of the kinds `tool` and `home_link` is
  answered `forbidden` on every chat route and topic, and an AI assistant's
  token is refused (`unauthorized`) as it is everywhere outside `/mcp/v1`;
  the list of MCP tools is the same with chat on or off. The phone app uses its person's
  session; it has no token of its own. Membership changes of a
  conversation (who, by whom, when) are lines of the conversation itself,
  which only its members see. The activity log and the record of changes
  hold only what names no conversation: chat turned on or off, a keeping
  time changed, an erase asked for or taken back. A group conversation
  shows its members as people; that some of them form a group is shown
  only to those who may see that group. The home-screen card shows a
  conversation only to its members, and to anyone else nothing, not even
  its name.
- **Chat is off in a demo:** every chat route there answers `chat_off`.
- **An administrator who changes groups can enter a conversation, and is
  seen doing it.** Whoever joins through a group joins from that moment,
  reads nothing from before, and the conversation shows that they joined.
- **Who may talk to whom** is `Rights.chat` of a person and of their
  groups, an object: `Rights.chat.level` (`full`, `invited` or `none`) and
  `Rights.chat.with`, the groups whose people they may be in a conversation
  with. On a ready-made group, `Rights.chat` left out means the core's
  default for that group, and an empty object means that the group sets
  nothing. Among the groups that set it and the
  person's own rights the widest of `full`, `invited` and `none` counts, as
  for other rights, so to stop one person's chat an administrator takes
  them out of the groups that give it, or sets those groups to `none`. A
  `with` anywhere among them is a limit: the person may be in a conversation
  only with people whom one of those lists names; a group or own rights
  that set no `with` add nobody and lift nothing. What the core assumes
  while nothing is written: Hosts and Inner circle `full`; Young ones
  `full`, `with` Hosts, Inner circle and Young ones; Guests `invited`; a
  person in none of these `full` if they live here, else `invited`. A
  `with` that names a removed group loses it, and the page of rights shows
  it; one left empty leaves only the home's administrators. Everyone who
  has chat may start a direct conversation with an administrator of the
  home. The check holds for every member: a conversation is never made or
  widened into one that holds two people who may not talk to each other,
  not by hand, not through a group, not by someone starting to live here;
  a narrowing of rights takes out at once the one whom the other's list
  does not name, and a direct conversation between them stays to read and
  takes no new message. So does a direct conversation while one of its two
  is out of it, for the other to read: while their chat is `none` or they
  are no member of the flat, until they may chat there again and are in it
  again as they were; once they were removed from the home, for good. In
  Family the one left out is the one whom the other's list does not name,
  never the child; where each leaves the other out, the one who came to
  live here later; the administrators are told who and why, and turning
  chat on never fails because of it.
- **Pictures.** A picture from a person is made anew by the client, which
  leaves no location or device data in it; the core takes JPEG, PNG and
  WebP by their first bytes, never by the name or the stated type, refuses
  a file that still carries such data, another type or one too large, and
  changes no byte. It reads an upload in a stream, never whole in memory,
  takes at most 2 at once in the installation, and keeps at most 5 unused
  ones for a person, each deleted after 10 minutes unused. A picture is
  served only to the conversation's members, as a download a browser never
  runs: a fixed content type, `nosniff` and a policy that allows nothing.
  A camera's still is shown only to members who may see that camera now,
  on both picture routes, a pin, the Chat card, a saved file and the text a
  screen reader reads; to the others the message says "a picture from a
  camera you cannot see", without the camera's name. On a wall panel a
  still is shown only when that camera's card is on the screen the panel
  shows (its own layer or the home's layer saved for everyone names it, less
  what the panel's layer hides; with neither saved, every camera its sign-in
  may see), never more than the sign-in may see. A page in panel mode names
  its panel on the event connection, and the core sends it no alert, no
  clear, no overview and no count, and takes from it no read mark and no
  writing mark. The core copies a still from the camera module in a stream
  of at most 2 MiB, leaving out its location and device data (a JPEG's Exif
  and XMP blocks) and changing no other byte, as it does for a camera's
  card and for nothing else
  ([module protocol](../contracts/module-protocol.md#pictures)).
- **Saved files, backups and leaving.** A person saves only the
  conversations they are in, from their start, as the one function decides,
  one saving at a time in the installation; a tool's token and an AI
  connection save nothing, and nothing is saved at a wall panel (`?panel=`
  is refused). A household's backup holds every chat file and its
  pictures, and whoever holds the backup can read them, as the page that
  turns chat on says; a building's backup holds no flat's chat, and a
  flat's move-out deletes it. A restore never replaces a chat file there
  is, and a whole restore sets aside the chat of a home it does not have,
  so that no home made later under that id reads it. A home is neither
  moved away nor removed while it keeps chat, until its chat is erased with
  its 7 days. A person removed is out of every conversation at once; their
  messages stay under their name or go, as the administrator who removes
  them chooses, and their unused uploads go with them.
- **Input is bounded at the door:** sizes before parsing (a message of
  4,000 characters, 50 parts and 16 KiB as stored), a known set of part
  kinds, and ids that exist and that the writer may name. The words a
  mention or a value shows are worked out by the core for each
  reader from what they may see, never stored as the writer's client wrote
  them. Text is always drawn as text, and no page ever builds markup from a
  message; an address becomes a link only when it is `http` or `https`,
  and no preview is fetched.
- **Pace.** A person: 30 messages a minute and 1,000 a day, 10 new
  conversations a day. An installation: 120 messages a minute and 20,000 a
  day, from people and automations together. Automations: 10 messages a
  minute into a conversation, 60 an hour from one rule, 300 a day in a
  home, one mention of `everyone` in a conversation in 10 minutes, and a
  rule started by messages at most 20 times a minute; a chain of runs stops
  after 8, and the home's own messages start nothing. Beyond a person's or
  the installation's pace the answer is "too many" with when to try again
  (`429 limit_reached`, `limit` with the limit's name, and
  `retry_after_s`); beyond an automation's, the result is `limit_reached`,
  nothing is written, and the trace and Rule health say so. What a page sends
  after a lost connection goes at this pace and is not refused for it. Pace
  is counted in memory only, with nothing held once a count's time has
  passed, and nothing while chat is off.
- **The wall panel.** The Chat card is offered in panel mode only on a
  panel the hub knows that has a PIN, so that leaving panel mode needs the
  PIN, and the step that puts it there says "Whoever leaves panel mode here
  can read all of your conversations." It uses the session of the person
  signed in on that browser, who must be a member. In panel mode it offers
  only reading, writing, and changing or removing what was written at that
  panel in the last 5 minutes, and the page sends nothing else: no
  reaction, pin, button, search, saving, change of members or settings,
  read mark, writing mark or cleared notification. A message written there
  is stored as written at the panel (`via`), with whose session wrote it
  and the panel's name the hub knows; the name chosen there is a label,
  not a proof, so it gives nobody's rights, answers no button and starts no
  automation.
- **Automations.** The home hears only what is said to it (A97), and a
  person's words stay where they were written: the rules' check refuses
  them anywhere else (`words_stay`), and no trace, note, activity entry,
  replay or kept run holds them (A98;
  [rules.md, "Words stay where they were written"](../contracts/rules.md#words-stay-where-they-were-written)).
  A run that a message, an answer or a routine's button started has that
  person behind it, and so does a run whose notification's button someone
  answered: whoever answers becomes the run's person. A command to a
  protected kind is sent only when that person may give it by hand now, and
  any other command only to a device that person may control, unless the
  rule names them; being among a notify's `to` counts as being named
  ([rules.md, "Causes and loops"](../contracts/rules.md#causes-and-loops)).
  When the person can no longer be found, the command is not sent. A rule
  works only in conversations its saver is a member of, and is looked at
  again at every run; an assistant's draft is checked so for the person it
  is drafted for. A trace read by someone who is not a member of the
  conversation, by a token or by an AI connection shows none of the facts
  of a message that started its run or that it waited for (`hidden`), nor
  the name of that conversation or who answered there.
- **Alerts that leave the home** are checked first: their hours, the home
  network only and their sign-in, so a guest whose hours ended gets
  nothing. What a person's outside channel is told holds no words ("Amy
  wrote to you in Family"), and is in no entry of the activity log, since
  it names a conversation; a chat message is never written to the
  notification inbox.
- **What is said honestly.** Whoever holds the hub or can make its backups
  can read the messages, and an administrator can set a person's password;
  only encryption from end to end between people would protect against
  that, and it is not built, because the home is one end of every
  conversation it is in and serves the pages itself (A99). The page that
  turns chat on says so before the switch, with where messages are kept,
  that administrators cannot open conversations they are not in, and that
  from away chat needs the home to be reachable (Remote Link or a VPN); in
  a building it names the building's operator as the one who runs the hub
  and says that a flat's chat has no backup. Each person is told the same,
  in the same words, the first time they open Chat, and it stays on "Who
  reads this". When someone else sets a person's password or turns off
  their second step, that person's Chat says so at their next sign-in,
  with who and when. What protects messages: TLS at home, a relay that
  cannot read, off-site backups encrypted at home, files readable only by
  the core's user.
- **Backups and erasing.** In a household the chat files and pictures are
  in every backup; in a building a flat's chat is never in the
  installation's backup and is never restored by the building's
  administrators. A restore leaves the chat files that exist as they are.
  The interface says that a removed message may already have been read and
  may remain in a backup made before. A person erases their own messages,
  one by one or all at once, and the home's messages that hold their words
  go with them; an administrator may erase all of a home's chat without
  reading it, after 7 days, with every member told at once and able to save
  theirs, and the activity log naming who asked.
- **Tests** cover the table of the one function against every route, topic
  and rule path; a conversation with a child that a group change would
  widen; an administrator's every route and topic for a conversation they
  are not in; a still refused, on every way it can reach someone, to a
  member without the right; a guest's "@Home open the garage"; a message
  written at a wall panel starting nothing; and no trace, activity entry,
  replay or kept run holding a message's words.

## What protects a home from the marketplace

The design is in
[architecture.md, "The marketplace"](../architecture.md#the-marketplace) and
the [marketplace contract](../contracts/marketplace.md#labels-and-trust);
these are the parts a review of it starts from. What of it is built is in
[what the app installs](../contracts/marketplace.md#what-the-app-installs).

- **What a home relies on is the catalogue's address and the repository
  behind it.** Nothing of the marketplace is signed. A home reads one plain
  file over HTTPS from the branch `published` of the marketplace's repository on
  GitHub, and shows Official and Community as that file says. Whoever took over
  that repository could offer an item or an app under a wrong label, or hide a
  withdrawal. They could not install anything without an administrator, or
  replace HomeSM, whose updates come from another repository
  ([HomeSM's own updates](#homesms-own-updates)).
- **An app comes from the repository it names.** In HomeSM's own catalogue an
  app is taken only when each of its files is a release of the repository the
  catalogue names for it, with the SHA-256 and the length of the catalogue; the
  person sees that repository before installing. An app with a file from
  anywhere else is not listed. Whether apps are listed at all is a switch of the
  marketplace's repository, off until its owner turns it on.
- **The account and the address are what an attacker would go for,** and
  the marketplace is not made public before they are guarded: the
  organisation's only owner is the maintainer's own account, with a
  passkey; two-step sign-in is required of every member; the marketplace's
  main branch changes only through a pull request approved by the person
  who merges, the maintainer or the one other person the maintainer names; the domain
  is verified for the organisation. The account that builders and their
  tools work with opens pull requests and comments, and cannot merge.
- **The check decides, and its two halves are apart.** What people send with
  the form is on a branch of its own, `community`, which the robot writes.
  The job that reads a submission has a token that can only read and no
  secret; it reads the text as data, and installs and runs nothing from it.
  The job that writes takes the first one's result, checks it again by
  itself, and adds one item under the sender's own name. A person merges
  only what appears as HomeSM's own, and withdraws or blocks what turned out
  bad. What passed the check can still be useless or untrue: the label
  "Community" says that nobody at HomeSM tried it.
- **An app is a program with HomeSM's own rights on the machine.** Nobody reads
  its code, and nothing holds it: it runs as HomeSM's user, so it can read
  HomeSM's data folder with its keys and passwords, reach the home network and
  the internet, and end HomeSM. This is said in one sentence each time before
  one is installed. What stands against a harmful one: only an administrator
  installs it; its file is taken only from the releases of the repository the
  list names, with the SHA-256 the list names; no new version installs itself; a
  repository that changed hands is no longer followed; a withdrawn or blocked
  app is stopped in every home that reads the list, within a day, and only a
  later list ends a block. An app that ran before it was blocked may have done
  its harm already, and may keep a program of its own running that HomeSM does
  not know, so whoever had it changes the passwords HomeSM held.
- **An app from a link is listed by nobody.** The home checks its release as
  the marketplace would, marks it "Not listed" wherever it is named, and
  still refuses it when its repository is blocked.
- **An author cannot write the label.** Official and Community come from
  the catalogue, Not listed from the home itself, and the app draws the label as an element of its own,
  before any text of the author's. The check refuses, in a community item's
  name, summary and author name, the words official, homesm,
  verified, tested and certified, look-alike letters that are not ASCII,
  and control and direction characters. A home shows Official only for a
  catalogue from the address built into the program.
- **In the home** only an administrator installs, and nothing updates by
  itself; an item's file is used only with the SHA-256 and the size its
  catalogue names, read in memory and never unpacked; a description or a
  recipe passes the check that a file imported by hand passes; a
  catalogue is not compared with the one held before, so a true one fetched
  later always takes a false one's place; and a catalogue dated more than a day ahead of the home's
  clock is refused.
- **A description is not inert:** it names addresses, and it says where a
  password goes. A description from the marketplace is therefore held, in
  the module for described devices, to rules of its own: its addresses come
  from what the person typed or are shown by name before it is installed
  or updated; the machine's own and loopback addresses are refused; a password
  goes only to the address the person entered
  ([marketplace](../contracts/marketplace.md#a-description-from-the-marketplace)).
- **A recipe names no address of its own:** a web request in it goes only
  to a web service that is already set up in the home, and its commands
  only to the devices a person puts in its blanks
  ([rules](../contracts/rules.md#recipes)).
- **A card is a stranger's script in the browser of everyone in the home,**
  so the browser holds it: a sandboxed frame without an origin, a policy that
  loads and sends nothing, a frame that HomeSM's page lets go to no other
  site, and no WebRTC, the one way out that a policy leaves open
  (`crates/homesm-core/src/cards/card.js`). It is told of the devices a
  person chose for it and of nothing else, and its commands go through the
  one command path with the rights of whoever uses it
  ([cards](../contracts/cards.md#what-holds-a-card)).

## A program of the administrator's own

Nothing protects a machine from a program its administrator attaches, and
HomeSM says so instead of pretending ([architecture.md, A8](../architecture.md#the-main-decisions)).

- **Only on the machine.** No page of HomeSM, no call of the API and no
  marketplace entry attaches, installs or links to such a program; it is
  attached only by a start option on the machine. The Commands module is a
  different thing: it runs programs that are already on the machine, named
  by an administrator, as HomeSM's user
  ([the module](../modules/commands.md)).
- **Attached, never started.** The core connects to a program that person
  started, and does not attach it in safe mode. A public demo does not
  start with one named.
- **Named where no update and no restore writes.** The ids are a start
  option, an environment variable or lines of the file `developer-modules`
  in the data folder. No route of the core's API writes that file, no
  backup holds it and no restore brings one. An id of one of HomeSM's own
  modules names nothing: the core refuses it, starts all the same and tells
  the installation's administrators.
- **"Only on the machine" is the Commands module's boundary too.** With
  the Commands module turned on, an administrator defines from the web page
  any program of the machine by its path, run as HomeSM's user, which owns
  the data folder: such a program can write `developer-modules`, and start
  a program. So an administrator of the home who has turned that module on
  holds what an administrator of the machine holds, with or without a
  developer module. The Commands module is off until an administrator turns
  it on, only an administrator defines its programs, and that is where this
  boundary is kept ([the module](../modules/commands.md)).
- **A socket folder apart, for one user.** The programs listen in
  `<runtime dir>/developer/`, which the core makes with mode 0700 for its
  own user, or with mode 0770 and the group of the one user named for
  them. That group must be the user's own, of the user's name, with no
  member but that user and HomeSM's: through a shared group (`nogroup`,
  `users`) everyone in it could make and remove sockets there, which the
  user check would still refuse as programs but which would keep the
  module out; the core attaches none then. A program under a user of its
  own writes only in that folder, so it cannot take the place of a socket
  of HomeSM's own modules, and the core goes on only when the process that
  listens runs as that user and says the id it was named with
  ([module protocol](../contracts/module-protocol.md#a-developer-module)).
- **What a user of its own keeps it from.** On Linux HomeSM keeps
  everything in its data folder for its own user: its file mask is 077,
  every database is opened with mode 0600, and at each start the group's
  and the others' rights are taken from what was in the folder's root
  already (`crates/homesm-core/src/private.rs`;
  [running](../running.md#the-data-folder)). A program under another user
  passes through the data folder to its socket, sees the names there and
  opens nothing HomeSM keeps: not `home.db` with the people and their
  password hashes, not a backup, not a module's keys. Run as the user HomeSM runs
  as, which is the only way on an SMHUB, it can read and change all of it.
- **Its own devices, operations and conversations only.** The core accepts
  from it that module's own devices, values and events, as from any module;
  an operation is moved only by the module it was started in, and a set-up
  conversation only by the module that began it, so a step it sends for
  another module's conversation is dropped and it cannot take one over to
  be sent what a person types next. The core hands it nothing: no token, no
  address of the API, no socket of the home's broker. That bounds what it
  does through HomeSM, not what it does on the machine: there it has
  whatever rights the person gave it.
- **Only its own switch attaches it.** A developer module that an
  administrator turned off is connected to by nothing else: a restart of a
  module that is off is refused, the host starts none that is off whoever
  asks, and "Add a device", which turns on the modules of HomeSM's own that
  a way of connecting needs, leaves it off and says where its switch is.
  The safe mode and the switch are looked at again before every try to
  connect.
- **Marked on every page.** While one is attached, every page shows
  "Developer mode: a program of your own is set up as a module": the shell's pages,
  a wall panel, the page that asks about an AI assistant and the page right
  after the first run. The mark is answered to people who are signed in,
  never to a stranger at the home's address, and it cannot be closed; it
  holds while one is turned on outside the safe mode, and while the core is
  connected to one whatever its switch says. Only administrators of the
  installation turn such a module off and on.
- **Its words never stand alone.** The module is labelled "Your own
  program, checked by nobody", and its page says that the program can read
  everything on this machine. The label is an element of HomeSM's own
  before every word the program wrote, wherever the app shows one: its
  name, a name people look for, a set-up conversation's title and every
  step of it (a conversation can ask for any password), a network or a
  radio it reports, what its search found, what it says of its state. A
  conversation that sets up a network of a kind HomeSM has itself (Zigbee,
  Z-Wave) is offered under the label with the title the program gave it,
  never by HomeSM's own button for that network. Where HomeSM names the
  program in a sentence of its own, the Home screen's alert and the
  activity log, it says "Your own program (id)". The core keeps a name of
  60 characters without the characters nobody sees, and never a name of
  HomeSM's own: one that holds "HomeSM", or is a name of one
  of HomeSM's modules, gives way to the id.
- **No page attaches a program of one's own.** The marketplace installs apps,
  which HomeSM starts and can stop ([apps](../contracts/apps.md)); a program
  of the administrator's own is named only on the machine.
- **Limits.** Four developer modules; their memory is not capped, since
  the program is the person's own; a backup asks them for nothing. What a
  program says of itself is bounded
  ([module protocol](../contracts/module-protocol.md#a-developer-module)).
- **Tests** play the person's program against a core
  (`crates/homesm-core/src/host/developer_tests.rs`): connected to and
  never started, marked, the id it says and the safe mode, an id of
  HomeSM's own refused, the switch as the administrators', off and a
  restart, a start that passed the safe mode, what it says of itself, a
  device, an operation and a set-up conversation of another module, a demo
  with one named, what a flat's administrator is told, and, where the
  tests run as root, a program under another user than the named one and a
  user with a shared group. What is named, the names file's encodings, the
  group and the folder are tested in `crates/homesm-core/src/developer.rs`,
  the closing of the data folder in `private.rs`, and the app's part in
  `ui/tests/own-program.test.mjs`.

## Secrets in development

- No secret is ever committed: passwords, keys, tokens, the hub login. The
  hub login lives in smhub-docs' git-ignored `.credentials`.
- Test values for the product's own pages are generated or come from the
  repository's example files. A second step in a test home is set up with a
  code worked out from the secret the API answers
  (`tools/contracts/api-check.mjs`), never with a person's own app.
- Remote Link's signing keys never enter CI or a developer's machine. They live
  in the key service, which exports nothing
  ([The signing keys](#the-signing-keys)). A key used only by tests is made
  by the test, or is a fixture that says "test only" in its name and in its
  text.
- The one exception is the key of the Android app, which Android asks to be the
  same for every version. It is a secret of the GitHub environment
  `android-signing`, given to runs on `main` alone and read by one job that
  builds nothing ([CI](ci.md#set-up-once-on-github)). It proves that an update
  of the app comes from the app's maker, and signs nothing else.
