# The remote-access protocol

How a home talks to HomeSM Remote Link: the keys, the licence token, the tunnel
to the relays, the home's own certificate, and the calls to the account
service. What Remote Link is for the people of a home is on
[its page](../remote-access/remote-link.md).

The protocol is public and lives here, so anyone can check what a home sends
to Remote Link. Its machine-readable definitions are:

| What | Definition | Checked examples |
|---|---|---|
| The licence token | [`licence-token.schema.json`](../../contracts/schemas/licence-token.schema.json) | [`contracts/examples/remote-access/`](../../contracts/examples/remote-access/), `*.licence.json` |
| The tunnel's messages | [`tunnel.schema.json`](../../contracts/schemas/tunnel.schema.json) | the same folder, `*.tunnel.json`: every message, every reason and every notice |
| The list of the account service's keys | [`service-keys.schema.json`](../../contracts/schemas/service-keys.schema.json) | the same folder, `current.service-keys.json`; signed, `contracts/remote-link/examples/current.KeyList.json` |
| The service root's keys file | [`service-root-keys.schema.json`](../../contracts/schemas/service-root-keys.schema.json) | the same folder, `examples.service-root-keys.json`; the file programs are built with is [`contracts/keys/service-root-keys.json`](../../contracts/keys/service-root-keys.json) |
| The account service's API | [`contracts/remote-link/openapi.yaml`](../../contracts/remote-link/openapi.yaml) | [`contracts/remote-link/examples/`](../../contracts/remote-link/examples/): every body, every error code, the signed answer, and two signed requests |

The Rust crate [`homesm-remote-link-proto`](../../crates/homesm-remote-link-proto/) holds
all of it as plain data and checks: the messages and the tunnel's proof, the
token, the signed list of keys and the signed answers, the request
signatures, key pairs and thumbprints, a home's name, the bodies of the
calls. The home uses it, and so do Remote Link's programs (the account
service, the relays, the account pages), which are built in Remote Link's
own repository against this page: one crate on both sides, so the two cannot
drift apart. It opens no connection and reads no clock. Its tests read every
example above and verify every signature in them, and check the crate
against a second implementation, Node.js 24 with OpenSSL inside, both ways
([`tests/fixtures`](../../crates/homesm-remote-link-proto/tests/fixtures/README.md)).

The keys that sign in the examples are test keys made from bytes written in
the crate's [`tests/examples.rs`](../../crates/homesm-remote-link-proto/tests/examples.rs),
which also writes the examples again. Anyone can sign with them, and no
program may trust them. The tunnel's proofs in the examples are made for the
exporter value of the 32 bytes 0 to 31.

## Names

The service is HomeSM Remote Link: the brand's domain is `home-sm.com` and
the homes' domain `myhome-sm.com`. The examples in
`contracts/` write `brand.example` for the brand's domain and
`mybrand.example` for the homes' domain, and the test environment on a
developer's PC uses `brand.test` and `mybrand.test`.

| What | Address |
|---|---|
| The account service | `https://api.home-sm.com/v1` |
| The licence token's issuer (`iss`) | `https://api.home-sm.com` |
| The account pages, where a person links a home and pays | `https://account.home-sm.com` |
| The relays of the group `eu1` | `<letter>.eu1.relay.home-sm.com`, the first `a.eu1.relay.home-sm.com` |
| A home | `https://<name>.myhome-sm.com` |

Homes have a domain of their own so that a home's page can never touch the
account pages' cookies, and so that a complaint about one home cannot block
the brand's domain.

No program has an address built in as its only choice. The home takes the
account service's address from `--remote-link <url>` or `HOMESM_REMOTE_LINK` (by default
the one above), and extra trusted roots for its connections to Remote Link from
`--extra-roots <file>` or `HOMESM_EXTRA_ROOTS`: a person who runs these
services on servers of their own needs both, and so does the test environment. Everything else (relays,
certificate authorities, the account pages) the home learns from the account
service.

## Keys

**Every identity is a pair.** Every identity of Remote Link (the hub, a
relay, the account service) is a pair of keys of two unrelated kinds, a
classical one on an elliptic curve and a post-quantum one on lattices
(ML-DSA, NIST's FIPS 204), and whoever checks an identity checks both
halves: nothing accepts a pair on one half. Two keys are single classical
keys: the home's public certificate key and its ACME account key (the last
two rows). A browser's trust in a home rests on that public certificate
alone.

| Key | Classical half | Post-quantum half | Where it lives | What it does |
|---|---|---|---|---|
| **The hub key** | ECDSA P-384 | ML-DSA-65 | made on the home's machine when Remote Link is turned on; never leaves it | signs the home's calls to the account service; its P-384 half is the home's client certificate on the tunnel, its ML-DSA half gives the tunnel's proof |
| **A relay key** | ECDSA P-384 | ML-DSA-65 | made on the relay at its first start, in its key file; never leaves it | signs the relay's calls to the account service; the relay's server certificate on the tunnel and its proof |
| **The licence keys** | ECDSA P-384, `lic-ec-YYYY-MM` | ML-DSA-87, `lic-ml-YYYY-MM` | the account service's key service, which signs at a distance and never gives a key out | sign licence tokens, and nothing else |
| **The answers keys** | ECDSA P-384, `ans-ec-YYYY-MM` | ML-DSA-87, `ans-ml-YYYY-MM` | the same | sign the account service's answers a home acts on (`GET /services`), and nothing else |
| **The service root** | ECDSA P-384, `root-ec-YYYY` | ML-DSA-87, `root-ml-YYYY` | the key service, used only by an operator's tool; a reserve pair (`root-ec-reserve-YYYY`, `root-ml-reserve-YYYY`) is made and kept offline | signs the list of the licence and answers keys; its public keys are built into homes and relays |
| **The certificate key** | ECDSA P-384 | none | made on the home's machine; never leaves it | the key of the home's public certificate for `<name>.myhome-sm.com` |
| **The ACME account key** | ECDSA P-256 | none | made on the home's machine | the home's own account at the certificate authority; its library makes no other kind, and it gets no certificate without the check of the name |

Each algorithm is written once in the crate, as a named constant. A P-384
signature is r and s, 48 bytes each, big-endian (the form JOSE uses, never
DER); an ML-DSA signature is ML-DSA.Sign, not pre-hashed, with an empty
context: 3,309 bytes for ML-DSA-65 and 4,627 for ML-DSA-87.

- **A pair's public form** in JSON:
  `{"ec":"<the 97-byte uncompressed P-384 point>","ml":"<the ML-DSA public key as FIPS 204 encodes it>"}`,
  each in base64url without padding, and no other member.
- **A pair's thumbprint** is the SHA-256, in base64url without padding (43
  characters), of: the ASCII bytes of `homesm-key-pair-v1`, a line feed, the
  length of the `ec` bytes as four bytes big-endian, the `ec` bytes, the
  length of the `ml` bytes as four bytes big-endian, the `ml` bytes. The
  token's `hub_key`, a signature's `keyid` and a relay's `key` are such
  thumbprints.
- **On the tunnel** each end presents a self-signed certificate of the P-384
  half of its pair, and then proves the ML-DSA half ([the tunnel](#the-tunnel)).
  The other end takes the public key from the certificate and nothing else:
  no name, no dates, no chain. Who a pair belongs to is known beforehand, to
  the home from the account service's signed list of relays, to the relay
  from the licence token. The tunnel therefore does not depend on any
  certificate authority.
- **The account service's keys** are listed one key at a time, each with its
  `kid`, its `alg` (`ES384` or `ML-DSA-87`, the names JOSE gives them, RFC
  9964) and its use, in [the list of keys](#the-list-of-keys). A key whose id
  does not agree with its algorithm and its use is no key.

## The list of keys

`GET /keys` answers a signed file: a payload in base64url without padding,
and the signatures over it. Anyone may ask for it; what makes it trusted is the
signature of the service root, never the connection's certificate.

```json
{ "format": 1, "payload": "<base64url>", "signatures": [
    { "kid": "root-ec-2027", "alg": "ES384",     "sig": "…" },
    { "kid": "root-ml-2027", "alg": "ML-DSA-87", "sig": "…" } ] }
```

- **The statement** every signature is made over: the ASCII bytes of
  `homesm-service-keys-v1`, a line feed, the 128 lower-case hexadecimal
  characters of the SHA-512 of the payload's bytes, a line feed.
- **The rule:** for each of the two algorithms, one signature verifies by a
  service root key of that algorithm that is not past its `not_after`. A
  signature is looked at only when its `kid` names a root key and its `alg`
  is that key's. A list carries two to four signatures (four while a root
  key is replaced). Nothing of the payload is read before both have verified.
- **The payload:** `{ "kind": "service-keys", "iss", "seq", "issued", "keys" }`:
  `iss` the account service whose keys these are (`https://api.home-sm.com`),
  `seq` a number that only grows, `issued` in seconds since 1970, and at most
  16 keys, each `{ "kid", "alg", "use", "public_key", "not_after"? }` with
  `use` `licence` or `answers`. A key that has stopped signing stays in the list with
  `not_after`, 4 days after its last token, and is removed after that.
- **A list does not expire.** It is signed once and is good until a later one
  takes its place, so remote access never stops because nobody signed a list
  again in time. A key is withdrawn by a new list with a higher `seq` that
  does not name it, or names it with `not_after`: a relay takes that list
  within a day, a home when it meets the first token of the new key, and
  neither goes back to an older one.
- **A reader** (a home, a relay) refuses a list of another issuer (`iss` is
  not the issuer it is set up for), and one whose `seq` is lower than the
  highest it has accepted. Every reader keeps that highest number: a home in
  its secret document with the list, a relay in a file of its own, which no
  age passes over, beside the kept list. A reader whose clock is not set (it says a time before 2026) takes no first
  list: it waits and asks again, as it does when the service does not
  answer; once it holds one, it takes a later list by its `seq` alone. It
  asks again when a token
  or an answer names a `kid` it does not have, at most once a minute. A
  relay also asks at its start and once a day, and while the account service
  does not answer it asks again with pauses that double from 1 second to 60.
  A relay keeps the last list it accepted between two starts and may check
  tokens with it after a restart for at most the token lifetime (4 days), so
  that a relay that restarts while the account service is away still serves; a newer list replaces the kept one.
- **The service root's public keys** are built into the programs, from the
  keys file
  [`contracts/keys/service-root-keys.json`](../../contracts/keys/service-root-keys.json),
  which holds those of the HomeSM project's own service, or the file the
  variable `HOMESM_SERVICE_ROOT_KEYS` names when a program is built. A
  program built without them accepts no list and cannot use Remote Link:
  a home says so on its Remote Link page and in the state its API gives. A file that holds keys but not of both
  algorithms stops the build, and a test key (`root-ec-test-<name>`,
  `root-ml-test-<name>`) stops a build of the release profile unless
  `HOMESM_SERVICE_ROOT_KEYS_TEST=1` says that the program is for a test
  environment. A person who points HomeSM or a relay at an issuer of their
  own builds them with that issuer's root keys file in the same way.
- **Who signs the list:** a tool an operator runs when a key is made or
  replaced, with key files in tests and the root's keys in the key service in
  production. The account service serves the file it was given and cannot
  sign one: it has no access to the root.

## The licence token

A JWS in its JSON form (RFC 7515, section 7.2.1): an object with the claims
as its payload and exactly two signatures, one of each kind, by the licence
keys. It says what a home may use, and the relays act on it without asking
anyone.

```json
{
  "payload": "<the claims, base64url>",
  "signatures": [
    { "protected": "<base64url of {\"alg\":\"ES384\",\"typ\":\"homesm-licence+jwt\",\"kid\":\"lic-ec-2026-11\"}>", "signature": "<96 bytes, base64url>" },
    { "protected": "<base64url of {\"alg\":\"ML-DSA-87\",\"typ\":\"homesm-licence+jwt\",\"kid\":\"lic-ml-2026-11\"}>", "signature": "<4,627 bytes, base64url>" }
  ]
}
```

- **Signatures:** each over its own protected header, a dot, and the
  payload, as RFC 7515 says. A protected header is exactly `alg` (`ES384`
  or `ML-DSA-87`), `typ` (`homesm-licence+jwt`) and `kid`. No unprotected
  header and no other member: a header never points a verifier to a key or
  a rule of the sender's choosing.
- **Claims:** the issuer (`iss`); the audience (`aud`, always
  `homesm-remote-link`: every service that acts on a licence); the installation
  (`sub`, `h_…`); the home's name under the homes' domain (`name`); the
  thumbprint of the home's pair (`hub_key`); issued and expiry times (`iat`,
  `exp`, seconds since 1970, at most 4 days apart); an id for logs (`jti`);
  and the licence: its plan id, its features, paid until, state, the end of
  a grace period, and the monthly fair-use traffic.
- **The issuer is an address, compared, not a constant.** A verifier is set
  up with the issuer it trusts (`https://api.home-sm.com` in production)
  and refuses every other, so a test environment and a person's own
  servers issue tokens under their own address with the same programs.
- **Features, never the plan.** The home and the relays act on `features`
  and never on the plan's name, so plans and prices can change without a new
  version of HomeSM. The account service issues one feature,
  `remote_access`: the tunnel, the home's address and its certificate. The
  other features in the schema (`push_notifications`, `offsite_backup`,
  `voice`, `ai_drafts`) are for services that are not built.
- **States.** A token says `active`, `trial` or `grace`. In `grace` a
  payment failed and is being retried: everything keeps working until
  `grace_until`, 14 days after the failure. It is the account service that
  ends it: a token in `grace` always carries `grace_until` and never
  expires after it, so the last token of a grace period ends with the
  period and a relay needs no rule of its own. A licence with no state to
  show (`none`, `ended`) gets no token; `POST /tokens` answers `410`
  instead.
- **Lifetime.** A token lives 4 days at most, and the home renews it once a
  day, so an account service that cannot be reached for three days closes no
  tunnel. If renewal fails, the current token is used until it expires, and
  the people of the home are told after two failed days.
- **Size.** A token written out as JSON is at most 16 KiB. What each
  licence key signs, a protected header, the dot and the payload, is at
  most 4096 bytes: the key service signs nothing longer. A token the schema
  allows stays below both.
- **How it travels:** as an object, in the tunnel's `token` message and in
  the bodies that carry one (`linked`, `POST /tokens`).
- **A home accepts a token only for its own pair,** installation and name:
  `hub_key` is its pair's thumbprint, and once it is linked `sub` and `name`
  are the ones it was linked as. A home takes its installation and its name
  from its first token, which is signed; the answer that brought it
  (`linked`) carries nothing else.
- **A token is never enough by itself.** A relay sees the tokens of its
  homes. A relay acts on a token only in a tunnel whose home proved the
  pair the token names, and a service acts on one only in a call that
  carries the home's two signatures.
- **Nothing here switches a home off.** Without a token, a key or a network
  the home works as before; only Remote Link rests.

A verifier checks, in this order: the token is the JSON form with two
signatures, at most 16 KiB written out; each protected header is exactly as
above, one `ES384` and one `ML-DSA-87`; for each, its list of keys holds the
key `kid` names, with that algorithm and the use `licence`, and that key's
`not_after` has not passed; both signatures verify over their protected
header, the dot and the payload as they came;
`iss` is the issuer it is set up for; `aud` is `homesm-remote-link`; `exp` is
after `iat` and at most 4 days after it; `iat` is not more than 5 minutes
ahead of its clock; `exp` has not passed; the keys' `not_after` has not
passed. A machine whose clock is not set (it says a time before 2026)
checks everything but the times, and takes a token that passes as valid.

The schema says what the account service writes, and the account service
writes nothing else. A reader ignores a claim, a feature or a state it does
not know, so a newer account service does not lock an older home out.

## The tunnel

```mermaid
sequenceDiagram
  participant H as Home
  participant R as Relay
  participant V as Visitor
  H->>R: TLS 1.3, ALPN homesm-tunnel/1
  R-->>H: server certificate: the relay key's P-384 half, the one the signed list of relays names
  H->>R: client certificate: the hub key's P-384 half
  H->>R: hello (versions, the home's pair, its proof)
  R-->>H: proof (the relay's pair, its proof), before anything else
  R->>R: check the version and the home's proof (refused after the proof if either fails)
  H->>H: check the relay's proof and its thumbprint
  H->>R: token (the licence token)
  R->>R: check the token, that it names the home's pair, and the feature
  R-->>H: welcome (version, session, keep-alive)
  V->>R: TLS to k7f2q9.myhome-sm.com
  R->>H: new stream: stream line (visitor's address, name)
  R->>H: the visitor's bytes, unread
  H-->>V: TLS completes in the home
```

1. **Relay groups.** A home belongs to one group of relays (`eu1`). One
   wildcard DNS name per group, `*.myhome-sm.com`, is answered with
   the relays of the group that answer (with all of them when none does),
   and no record is made or changed for a home. A home
   keeps a tunnel to **every** relay of its group, so whichever relay a
   visitor reaches holds the home's tunnel, and losing one relay loses
   nothing. A group stays small, two or three relays; growth adds groups.
   The first group's homes are named straight under the homes' domain; a
   later group has a wildcard of its own and its homes are named
   `<name>.<group>.myhome-sm.com`. A name is given once over all
   groups, never once per group: the token names the home and not its
   group, so a home that opens a tunnel at a relay of another group takes
   nobody's place there.
2. **Connection.** The home connects to each relay of the signed list
   `GET /services` gave it, on its `host` and `port` (443), with TLS 1.3,
   offering the ALPN protocol `homesm-tunnel/1`. The list names each
   relay's pair by its thumbprint (`key`) and its P-384 half (`ec`). The
   home's TLS takes only a certificate of that `ec` key and checks the
   handshake's signature with it, so a server without that key fails in
   the handshake, before the home presents its own certificate (a
   self-signed one of the P-384 half of its hub key) or sends anything
   else. The home then goes on only when the relay's proof carries the
   pair the list names: its `ec`, and its thumbprint. When a relay fails
   in the handshake or proves another pair, the home asks `GET /services`
   again, at most once a minute.
3. **Visitors reach the same port.** A connection that offers
   `homesm-tunnel/1` is a home's. Every other is a visitor's, and the relay
   reads from it only the server name it asks for. A connection that names
   no home with an open tunnel, or no name at all, is closed without an
   answer.
4. **Streams.** Inside the TLS connection, streams are multiplexed with
   yamux, the home as its client. The home opens the first stream, the
   control stream; the relay opens one stream for each visitor's
   connection, at most `max_streams` at a time.
5. **Control messages** are JSON, one message a line, each line at most
   64 KiB with its line feed. They start in this order:

   | # | From | Message | What it carries |
   |---|---|---|---|
   | 1 | home | `hello` | `version`, `client`, `key` (its pair's public form), `proof` |
   | 2 | relay | `proof`, then possibly `refused` | `key` (its pair's public form), `proof` |
   | 3 | home | `token` | the licence token; the first opens the tunnel, later ones renew it |
   | 4 | relay | `welcome` or `refused` | the version, the session, the keep-alive interval, the streams |

   Later the home sends `token` (a renewed token), the relay `notice` and
   `goaway`. **A proof** is an ML-DSA-65 signature (ML-DSA.Sign, empty
   context) by the sender's post-quantum half, in base64url, over this
   statement: the ASCII bytes of `homesm-tunnel-proof-v1`, a line feed; the
   sender's role, `home` or `relay`, a line feed; the home's thumbprint, a
   line feed; the relay's thumbprint, a line feed; the 64 lower-case
   hexadecimal characters of 32 bytes of this TLS connection's exporter
   value for the label `EXPORTER-homesm-tunnel-proof-v1` with an empty
   context (RFC 8446, section 7.5), a line feed. An attacker in the middle
   has a different connection on each side, so a proof made for one does
   not fit the other. **Each end checks of the other** that the `ec` of the
   `key` it sent is the key of the certificate it presented in TLS, that
   its proof verifies, and then what it checks on the pair's thumbprint:
   the home, that the relay's is the one its list names; the relay, that
   the token's `hub_key` is the home's. **A relay proves itself before it
   refuses.** Once it has read a well-formed `hello`, the relay sends its
   `proof` first, made for the pair the `hello` names, and only then a
   `refused`, whatever the reason it can give at that point: `version`,
   `proof_invalid` (the home's proof does not verify, or its `ec` is not
   the certificate's), `overloaded`. A line it cannot read as `hello`
   gets nothing, and the connection is closed. The home sends no token
   before the relay's proof verified, and acts on a `refused` only when
   the relay's proof came before it and verified: it then keeps the
   refusal's reason and the wait it names. A `refused` with no verified
   proof before it is a connection lost, followed by the ordinary pause,
   and its reason, `retry_after_s` and `try` are not read. The relay opens
   no visitor's stream before `welcome`.
6. **Versions.** `hello.version` lists every version of the messages the
   home speaks. The relay picks the highest it speaks too and names it in
   `welcome`, or refuses with `version`. A line is read strictly: a field
   or a value its version's schema does not have makes the line an error
   and ends the tunnel, and a change to the messages is a new version.
   `hello`, `proof` and `refused` are read before a version is agreed, or
   when none is, so these keep the shape of version 1 in every version: a
   relay of any version reads a home's `hello` and proves itself, a home
   of any version checks that proof and then reads why it was refused
   (the home shows "outdated" for `version`), and what a later version has
   to say at the start it says in a message of its own after `welcome`.
7. **The relay checks** the first token as every verifier does (above),
   then that `hub_key` is the thumbprint of the pair the home proved, and
   that `remote_access` is among the features. It makes no call to anyone.
   It refuses with `proof_invalid`, `token_invalid`, `token_expired`,
   `key_mismatch` or `licence_ended`, and closes the connection after
   `refused`.
8. **Renewal.** The home sends each renewed token in a `token` message.
   The relay checks it as it checked the first, and that it is for the
   same installation, name and pair. A renewed token that passes takes
   the place of the tunnel's token; one that fails changes nothing, and
   the tunnel keeps the last token that passed. When that token ends
   within a day, the relay sends `notice` `token_expires_soon`; when it
   has expired, the relay closes the tunnel with `refused` `token_expired`.
9. **One tunnel per name and relay.** A second tunnel for the same name on
   the same relay replaces the first, which is closed with `refused`
   `replaced`. A home that is refused with `replaced` asks for a fresh
   token before it connects to that relay again: the answer tells a machine
   whose licence moved to another machine that it is linked no more, so two
   machines never take a name from each other in turns.
10. **A visitor's connection** arrives on a new stream that starts with one
    `stream` line (the visitor's address and port, and the name asked for),
    followed by the visitor's bytes exactly as sent, from the first. The
    home completes TLS with its own certificate, inside the core's process,
    and serves the connection as it serves the home network, marked as
    arrived through the relay. Whether a person is away is judged by that
    mark, never by the address the line names. The relay never holds a key
    that could read the traffic, and cannot add a header to a home's
    answers: the home itself tells search engines to stay out.
    The visitor's TLS is 1.3 only, with AES-256-GCM or ChaCha20-Poly1305,
    and its key exchange is the hybrid X25519MLKEM768 or, for a browser
    that cannot make it, P-384; a browser that offers neither is refused in
    the handshake. With the home's switch "From outside: post-quantum
    connections only" on, the hybrid is the only one. The home takes the
    key exchange in the browser's order of the groups it lists: one that
    lists the hybrid first but sent its first key share for another group
    is asked again for the hybrid; one that lists P-384 before the hybrid
    gets P-384. The home's certificate stays classical
    ([security](../development/security.md#what-protects-connections)). The
    relay passes the handshake as it passes every byte, and needs nothing
    of it.
11. **Keep-alive** uses yamux pings at the interval `welcome` gives (30 s
    unless it says otherwise), short enough for carrier NAT.
12. **Losing a relay.** The home connects again to the same relay with
    growing pauses: 1 s, doubling to 60 s, with jitter. Its tunnels to the
    group's other relays carry its visitors meanwhile. `refused` may name
    other relays to use (`try`) and `goaway` a relay to connect to
    (`reconnect_to`); the home uses such a name only when its list from
    `GET /services` has it, because that list is where it learns the key to
    accept.
13. **`goaway`.** A relay that is going down says so. Streams open on the
    tunnel have `within_s` to finish; the home opens a new tunnel to the
    relay once it answers again.
14. **Fair use.** The relays count the bytes they pass for an installation
    in each calendar month (UTC), both ways together. At 80 % of the
    token's `fair_use_bytes` a relay sends `notice` `fair_use_near`; at
    100 % it sends `fair_use_reached` and limits the tunnel to 1 Mbit/s
    until the month ends. It never closes a tunnel for traffic. Each relay
    reports its counts to the account service every hour and is answered
    with the month's total over all relays, from which it counts on: the
    limit holds across the relays of a group and across a relay's restart.
15. **Too many visitors.** A relay passes at most 120 new connections a
    minute to one name, at most 90 of them from one address (IPv6 by its
    first 64 bits), and closes further ones until the minute is over.

## The home's certificate

The tunnel comes first, the certificate second.

1. `GET /services` names the certificate authority's ACME directory
   (`acme.directory`) and a second authority's for when the first refuses
   or does not answer (`acme.fallback`). Both are authorities that take a
   new account with nothing but the account's key: the answer carries no
   binding to an account of the authority's own (RFC 8555, 7.3.4), so an
   authority that asks for one cannot be named.
2. The home orders a certificate for its name with an account of its own
   and proves the name with **TLS-ALPN-01** (RFC 8737): the authority
   connects to the name on port 443, the relay passes the connection
   through the tunnel like any visitor's, and the home answers it. The
   certificate key, ECDSA P-384, never leaves the home; a key a home kept
   from before that is of another kind is not read: a new one is made and
   the certificate ordered again. The home's account at the authority has
   a P-256 key, the only kind its ACME library makes; that key gets no
   certificate without the check of the name.
3. No DNS record is made or changed for a home, and the account service
   has no part in the order. The homes' zone carries one CAA record that
   names the authorities and the method.
4. Renewal starts 30 days before expiry. Until the first certificate
   arrives the home answers visitors with nothing readable, and its Remote
   Link page says that it is getting the certificate.

This is why a relay passes every connection for a home's name whatever
protocol it offers: the authority's check is one of them.

## Calls to the account service

HTTPS with JSON, at `https://api.home-sm.com/v1`. The API file
[`contracts/remote-link/openapi.yaml`](../../contracts/remote-link/openapi.yaml) defines
every call in full: the bodies, every status, the errors. Every time in a
body is an integer, seconds since 1970, as in the token.

| Call | Who | What it does |
|---|---|---|
| `POST /link-codes` | home | introduces the home's pair, with the home's name, HomeSM's version, the machine's model, and the installation's id when the home was linked before; answers a code (`WDJB-MJHT`), the link to open, when the code ends and how long a wait is held |
| `GET /link-codes/{code}/wait` | home | held open up to the time `POST /link-codes` announced (`wait_s`: 55 s by default, less where what stands in front of the service ends a silent connection sooner); answers `waiting`, or `linked` with the installation's id, the home's name and address, the group's relays and a first token; `410` when the code has ended |
| `POST /tokens` | home | a fresh licence token; `410` with the licence's state when it has ended |
| `GET /services` | home | a signed answer: the home's group and its relays (`id`, `host`, `port`, `key`), the certificate authorities, the address of the account pages ([signed answers](#signed-answers)) |
| `POST /unlink` | home | the home leaves the account; the licence stays with the account |
| `GET /keys` | anyone | the signed list of the licence and answers keys ([the list of keys](#the-list-of-keys)) |
| `POST /relays/enrol` | relay | introduces the relay's pair with a one-time enrolment code, the relay's group and host |
| `POST /relays/usage` | relay | bytes and connections per installation since the last report, every hour and at shutdown; answered with the month's totals |
| `POST /stripe/events` | Stripe | Stripe's signed events; each is handled once |
| `GET /health` | anyone | for the check from outside: `ok`, and the commit the service was built from |

**Linking.** The home asks for a link code and shows the link and its QR
code. The person opens it at the account pages, signs in with their e-mail
address and a code sent to it, confirms, and pays on Stripe's page.
Meanwhile the home waits on `GET /link-codes/{code}/wait`, calling again at
once after each `waiting` while the code is valid (15 minutes). `linked`
carries the first token and nothing else. The home takes its installation
and its name from the token and asks `GET /services` at once: from that
signed answer come its address, its group and its relays. It then opens
its tunnels, orders its certificate and shows its address. The account never opens the
home: people sign in to a home with the home's own accounts.

**The home does not poll.** It waits on `/wait` only while a link code is
open, renews its token once a day on an exact timer, and asks again
(`POST /tokens`, `GET /services`) when a person opens its Remote Link page,
at most once a minute. A change at the account (a payment, a failed payment, a
cancellation) therefore reaches the home at once when someone looks, within
a day otherwise, and within seconds during linking.

A page opened less than a minute after the home's last call makes no call
then. The home makes the same two calls once when that minute is over, on
an exact timer, whether it can connect with what it holds or not: one call
is pending at most, however often the page was opened, and none when it
was not. A person who ended the licence at the account pages therefore
sees remote access end within a minute of coming back to the home's page,
and a person who has paid again for a licence that had ended sees the home
connect within a minute, once the account service has the payment, without
opening the page again. The account pages bring the person back with the
payment already applied: their return page reads it from Stripe and makes
the licence active before it says so.

**A wait the service named is kept.** When the service's last answer to
`POST /tokens` or to `GET /services` named a wait (`retry_after_s` with
`429` or `503`: not before this many seconds), no opened page brings a call
before that wait is over. A page opened inside the minute or after it is
then answered by the one pending call at the later of the two moments, the
end of the minute and the end of the wait. The call a page brings asks
`POST /tokens` first: when that answer names a wait, `GET /services` does
not follow it, and the page stays kept for the pending call at the end of
the wait, which asks both.
Turning the link on at the home keeps a named wait as an opened page does.
An answer that is not this contract's (an error page from what stands in
front of the service) names no wait and ends none. A home counts a named
wait up to 6 hours, its longest pause after a renewal that failed.

The calls no person brings are not held in this way. The home's own renewal
comes at the end of a wait that `POST /tokens` named, whatever
`GET /services` named. A relay that asks the home for a fresh token (it
refused the one the home holds, or says that it ends soon), and a relay
that fails in the handshake with the key the home has for it, make the
home ask as the tunnel's rules say, a
minute after its last call at the soonest, whether a wait stands or not.

**Every call of a home or a relay is signed** with both halves of its pair,
by HTTP Message Signatures (RFC 9421) in one profile, two signatures in
every call:

- `sig1` is by the P-384 half (`ecdsa-p384-sha384` in the RFC's registry: r
  and s, 96 bytes), `sig2` by the ML-DSA-65 half (`ml-dsa-65`: ML-DSA.Sign,
  empty context, 3,309 bytes). Neither `Signature-Input` names an
  algorithm, because the profile leaves no choice;
- both cover the same components and carry the same `created`, `keyid` and
  `nonce`, so both are made over the same signature base;
- the covered components are `"@method"` and `"@target-uri"`, and for a
  call with a body `"content-digest"` and `"content-type"` after them. A
  call without a body covers the first two and sends neither field;
- `Content-Digest` (RFC 9530) is `sha-256=:<base64>:`, and the service
  checks it against the body; `Content-Type` is `application/json`;
- the parameters are `created`, `keyid` (the pair's thumbprint) and
  `nonce` (16 random bytes in base64url, new for every request), and no
  others;
- `@target-uri` is the address the caller used, exactly as sent.

```
Signature-Input: sig1=("@method" "@target-uri");created=1794009600;keyid="KpeOUKL2DXgaeMpnEGlfd0fNFMvQYgRB7nHzhBWJCag";nonce="CAgICAgICAgICAgICAgICA", sig2=("@method" "@target-uri");created=1794009600;keyid="KpeOUKL2DXgaeMpnEGlfd0fNFMvQYgRB7nHzhBWJCag";nonce="CAgICAgICAgICAgICAgICA"
Signature: sig1=:<base64 of 96 bytes>:, sig2=:<base64 of 3,309 bytes>:
```

The service refuses a call where either signature is missing or does not
verify, where the two differ in what they cover or in a parameter, whose
`created` is more than 5 minutes from its own time, either way, and a nonce
it saw from the same pair in the last 10 minutes: the nonce is checked once
for the call. With the refusal for the time it sends its own time, and a
caller whose clock is wrong signs once more with it.

The service learns a pair from the call that introduces it, `POST
/link-codes` for a home and `POST /relays/enrol` for a relay: the body
carries the pair's public form and the call is signed with both its halves.
Every later call is checked with the pair `keyid` names. A pair the service
does not know is answered `401` with `unknown_key`; to a home that was
linked this means that it is linked no more (it was removed at the account
pages, or its licence moved to another machine), and it rests its tunnels.

## Signed answers

What a home acts on from the account service is signed, never trusted for
the connection's certificate alone. `GET /services` answers a JWS in its
JSON form, as a token is, signed by the two **answers** keys, with `typ`
`homesm-services+jwt` and the claims `iss`, `sub` (the installation it is
for), `iat`, `exp` (at most 6 hours after `iat`) and the members of the
answer: `host` (the home's public host name), `group`, `relays` (each with
`id`, `host`, `port`, its pair's thumbprint `key` and the pair's P-384 half
`ec`), `acme` and `account`. A relay's ML-DSA half is not written there:
four of them would not fit the 4096 bytes a key signs; the relay's proof
carries its whole pair, which the home holds to the thumbprint. A home
checks the answer as it checks a token, with the keys whose use is
`answers`, and refuses one for another installation, of another issuer, or
that has expired; a machine whose clock is not set checks everything but
the times. Licence keys sign
nothing but tokens, answers keys nothing but answers.

A home takes nothing it shows or acts on from an unsigned part of an
answer. The answer to the wait for linking (`linked`) carries the token
alone, and the home reads its installation and its name from it. Its
address (`https://` and `host`), the host its certificate is for, its group
and its relays come from the signed `GET /services`; a `host` that is not
the token's `name` under a domain is refused.

**Stripe's events** carry Stripe's own signature in the `Stripe-Signature`
header: the time of signing and an HMAC-SHA256 of the time and the body
under the endpoint's secret. The service checks it over the body's bytes as
they came, within 5 minutes, handles each event id once, and answers `200`
at once. The home never talks to Stripe.

**Errors** have the shape of the home's own API,
`{ "error": { "code", "message" } }`, with `field`, `retry_after_s`, `now`
or `state` where a code has more to say. The API file lists the codes and
the status each goes with.

The schemas say what a writer sends. A reader of an answer ignores a field
it does not know, so the service can say more to homes that understand it
without breaking those that do not.

## Limits

The crate holds every limit and lifetime here as a named constant. Those
the account service or a relay keeps are settings of that program, with
this value as the default, so a test environment can shorten them. What
the home does by itself is fixed in the home: how often it renews and
asks, its pauses before it connects again, when it renews its certificate,
and when it tells its people that renewal fails.

| Limit | Value |
|---|---|
| Licence token lifetime | 4 days at most; renewed once a day |
| Telling the people of the home that renewal fails | after 2 days |
| A token, written out | 16 KiB |
| What a licence or answers key signs (a protected header, the dot and the payload) | 4096 bytes |
| An answer of the account service that a home or a relay reads, a token's (`linked`, `POST /tokens`) included | 160 KiB: the signed list of keys is the largest |
| Keys in the list | 16 |
| The signed list of keys | 128 KiB; 2 to 4 signatures; it does not expire |
| The service root's keys built into a program | 8 |
| A signed answer (`GET /services`) | `exp` at most 6 hours after `iat` |
| Asking for the key list again, for a token or an answer that names an unknown `kid` | at most once a minute |
| A relay's own asks for the key list | at its start and once a day; with pauses from 1 s doubling to 60 s while the service does not answer |
| A relay's kept key list, used after a restart | at most the token lifetime, 4 days; the file at most 128 KiB |
| The highest list number a reader accepted | kept for good: a home's in its secret document, a relay's in a file of its own |
| A first message of TLS (ClientHello) a relay reads | at least 4096 bytes (a relay may not be set lower): one with the hybrid key exchange is about 1.5 KB to 2 KB |
| A retired licence key stays accepted | 4 days after its last token |
| Grace after a failed payment | 14 days; no token expires after its end |
| A control message | 64 KiB, its line feed included |
| A tunnel's proof | an ML-DSA-65 signature, 3,309 bytes (4,412 characters) |
| Texts in a control message | `client`, `session` and `remote` 64 characters; a host name 253 |
| Versions a `hello` lists | 16 |
| Streams per tunnel | the relay's `max_streams`, 256 by default, 1024 at most |
| Keep-alive interval | 30 s by default, 10 s to 300 s |
| Pause before connecting to a relay again | 1 s doubling to 60 s, with jitter |
| Relays in a group | 2 or 3; 4 at most, while one is replaced |
| New visitor connections per name per minute | 120, of them 90 from one address, then the relay closes new ones until the minute is over |
| Fair use | the token's `fair_use_bytes` a calendar month, 50 GB by default; a notice at 80 % |
| Rate above fair use | 1 Mbit/s for the tunnel, until the month ends |
| A link code | 15 minutes; 5 per home an hour |
| A wait for linking | held 55 s by default, 300 s at most; the service announces the time it holds (`wait_s`) |
| Signed request age | 5 minutes, either way |
| A nonce is remembered | 10 minutes |
| A home asking again when its Remote Link page is opened | at most once a minute, and not before a wait the service named is over; a page opened sooner is answered by one call when the minute is over, or when such a wait is over if that is later, whether the home can connect or not |
| A body of a home's call | 16 KiB |
| `Signature-Input`, `Signature` | 1,024 and 6,144 bytes |
| A usage report | every hour and at shutdown; 5,000 installations and 512 KiB at most |
| A Stripe event | 256 KiB |
| Certificate renewal | starts 30 days before expiry |
| A sign-in code of the account pages | 10 minutes |
