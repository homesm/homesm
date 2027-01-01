# The app's link

How a phone with the HomeSM app reaches its home: the same way at home and
from outside. The home's end is the core (`crates/homesm-core/src/app_link.rs`),
both ends of the protocol are the crate `homesm-link`, and
`tools/link-client` is a phone's end for testing by hand. Everything a
second client needs is on this page.

These are phones with the HomeSM app paired to a home (Settings › Phones).
The presence module's "phones on the Wi-Fi" are another thing
([phones](../modules/phones.md)).

## What it is

Three layers, one inside the other:

1. **The outside layer:** TLS 1.3 with the hybrid key exchange
   X25519MLKEM768 alone and the cipher suites TLS_AES_256_GCM_SHA384 or
   TLS_CHACHA20_POLY1305_SHA256 (HomeSM's link `Own`,
   [security](../development/security.md#what-protects-connections)), the
   ALPN name `homesm-link/1`, to the self-signed certificate of the home's
   **link key**, which the phone pins.
2. **The inside layer:** the Noise protocol
   `Noise_NNpsk0_25519_ChaChaPoly_SHA512` (the Noise Protocol Framework,
   revision 34), keyed with a secret the phone and the home share, its
   prologue bound to the TLS connection around it by the connection's
   exporter value.
3. **Inside that:** plain HTTP/1.1 to the core's own server, the same API as
   on the home's listener ([API](api.md)); on a pairing connection, the
   lines of pairing.

Whoever completes the inside layer knows the shared secret: that is what
proves the phone and the home to each other. The certificate pin is a
second, classical check. A connection is protected while either the
classical key exchange, ML-KEM or the shared secret holds; the shared
secret is 256 bits used only with hashes and a symmetric cipher.

| What happens | The link |
|---|---|
| The 256-bit elliptic curves fall | holds: ML-KEM and the shared secret |
| The lattice family (ML-KEM) falls | holds: X25519 and the shared secret |
| Both fall, and every signature | holds while the shared secret is private: it is, unless someone changed the traffic of the home network while the phone was paired and the person confirmed the wrong phone |
| A phone is stolen and opened | the thief is that phone until it is removed; links recorded under a secret that was already replaced stay closed, because the secret has moved forward since; links recorded under the secret the phone still holds do not |

## The link key

An ECDSA P-384 key that the home makes when the first pairing is started,
with a self-signed certificate (common name `HomeSM link key`; its names
and dates mean nothing and are not checked). It is made, stored and taken
into use in one step, so two first pairings at once give one key. It is
kept in `secrets.db` and taken out of every backup: a home restored on
another machine has no link key, and its phones are paired again.

**The fingerprint** is the SHA-256 of the certificate's
SubjectPublicKeyInfo (DER), in base64url without padding: 43 characters.

## The pairing code

One line of text, at most 500 characters, which Settings › Phones shows as
a QR code and as text:

```
homesm-pair:1?f=<fingerprint>&s=<secret>&p=<phone>&a=<address>
```

| Field | What |
|---|---|
| `f` | the link key's fingerprint, 43 characters |
| `s` | the code's secret: 32 random bytes, base64url without padding, 43 characters |
| `p` | the id of the phone's entry, which becomes the phone's id: 1 to 64 characters of `A-Z a-z 0-9 _ -` (the home makes `ph_` and ten letters and digits) |
| `a` | the home's addresses for pairing, comma-separated, 1 to 4, each a host (an IPv4 address, an IPv6 address in square brackets, or a name) and a port. The home writes one: the address the browser reached the home at, with the link's port at home. The public name is not in the code: the phone learns it in the pairing's answer |

The four fields come in this order, each once; a reader refuses anything
else, and another version than `1`. A code is good once and for 5 minutes.
The home keeps the code's secret in memory only, until the pairing ends,
and writes nothing of it.

## Where the link is reached

- **At home:** the core's listener for the link (`--link-listen`, by default
  `0.0.0.0:8443`, on an SMHUB beside HomeSM's port 8090; on Windows
  `127.0.0.1:8443`, which no phone reaches), open only while the home has a
  link key. The phone connects to the address and port; it sends no server
  name for an address. **Pairing is accepted here only.**
- **From outside:** the home's public name on port 443, through Remote
  Link's relay, which passes the connection like any visitor's
  ([remote-access protocol](remote-access-protocol.md)). The TLS server name
  is the home's public name. A ClientHello that offers `homesm-link/1` is
  answered with the link key's certificate and the link's rules, whatever
  the administrator's switches say; one that offers `http/1.1` is a
  browser. A pairing connection through the relay is closed after its
  first line. With "Through Remote Link: paired apps only" on, a browser
  through the relay gets one plain page (`403`) and nothing else, and the
  link is served as before.

The ALPN name travels in clear in the ClientHello: the relay, and anyone on
the path, can tell a phone's link from a browser's connection, though not
what either carries.

The phone tries its addresses in turn.

## The outside layer

TLS 1.3, X25519MLKEM768 alone, TLS_AES_256_GCM_SHA384 or
TLS_CHACHA20_POLY1305_SHA256, ALPN `homesm-link/1` alone. No session is
resumed: every link is a full handshake.

The phone's check of the home's certificate: its fingerprint, computed as
above, equals the pinned one (compared in constant time), and the home's
signature of the handshake (`CertificateVerify`) verifies with that
certificate's key. Nothing else of the certificate is read. A phone that
finds another fingerprint ends the connection before sending anything.

**The exporter value:** once the handshake is done, both ends take 32
bytes from the TLS exporter (RFC 8446, 7.5) with the label
`EXPORTER-homesm-link-v1` and an empty context. It is that one
connection's own: someone in the middle who ended the phone's TLS and
opened another to the home has a different value on each side.

## The inside layer

1. **The first line.** The phone sends one line of JSON, ending with a line
   feed (0x0A), at most 256 bytes with it, as the first bytes inside TLS,
   within 2 seconds of the TLS handshake:
   - a paired phone: `{"link":1,"phone":"<id>","gen":<generation>}`;
   - pairing: `{"link":1,"pair":"<the code's p>"}`.

   The home answers nothing and closes the connection when it does not know
   the phone or the code, when the code is no longer waiting (ended, past
   its 5 minutes; one already claimed ends the pairing, below), when it does
   not hold the generation named, when the phone or code failed too often
   or the phone has 8 links open ([limits](#limits)), and for a pairing
   through the relay. The phone cannot tell these apart: one link closed so
   is a refusal of the moment, and only several in a row, on every address,
   mean that it is no longer paired (HomeSM's app says so after three rounds
   over every address, at most one counted each 2 minutes, spread over at
   least 10 minutes, in which every address answered and refused; another
   certificate than the pinned one is never such a refusal).
2. **The prologue:** the ASCII bytes of `homesm-link-v1` (`homesm-link-pair-v1`
   when pairing), a line feed, then the 32 bytes of the exporter value.
3. **The key (the Noise `psk`):**
   - pairing: the code's secret (32 bytes);
   - a paired phone: HKDF-SHA-512 (RFC 5869) of the phone's secret of the
     generation named, with an empty salt and the info `homesm-link-psk-v1`,
     32 bytes.
4. **The handshake:** `Noise_NNpsk0_25519_ChaChaPoly_SHA512`, the pattern
   `-> psk, e` then `<- e, ee`, the phone the initiator. Each handshake
   message is sent as a two-byte big-endian length and the message. Neither
   message carries a payload: each is exactly 48 bytes (an ephemeral X25519
   key and a tag); the home refuses a first message of another length. The
   phone sends its first line and its first message together; the home
   answers with its message.
5. **After it,** each direction is a stream of Noise transport messages,
   each sent as a two-byte big-endian length and the ciphertext: at most
   65,535 bytes, at least 16 (the tag), so at most 65,519 bytes of
   plaintext each. The HTTP bytes travel in them, cut anywhere. A message
   that does not decrypt ends the connection, and so does an end of the
   connection inside a message.

A first message that does not decrypt (another key, another prologue) is a
failed attempt of that phone or code from that source.

## Pairing

1. A person signed in at a browser on the home network opens Settings ›
   Phones and adds a phone (`POST /api/v1/phones/pairing`): the home makes
   its link key if it has none, opens its listener, and shows the code. A
   request through the relay or a tunnel, or from an address outside the
   home network, is refused (`403 home_network_only`).
2. The phone connects to the link's listener at home (the outside layer
   pinned to `f`), sends `{"link":1,"pair":"<p>"}` and completes the inside
   layer with the code's secret and the pairing prologue. The code is
   claimed from then on.
3. **The comparison code.** Both ends compute six digits from the inside
   layer's handshake hash (Noise's `h` after the handshake, 64 bytes, the
   same on both ends and another on each side of someone in the middle):
   HKDF-SHA-512 of the handshake hash, an empty salt, the info
   `homesm-link-pairing-compare-v1`, 64 bytes, read as 16 big-endian 32-bit
   numbers; the first below 4,294,000,000 (the largest multiple of
   1,000,000 under 2^32), modulo 1,000,000, written with six digits,
   leading zeros kept. Every code is equally likely. **A client shows them**
   (as `123 456`) and tells the person: "Pair only if the page shows the
   same numbers; if they differ, or if this phone says the code was already
   used, refuse it on the page and start again."
4. Inside, the phone sends one line of JSON:
   `{"name":"<its name>","model":"<its model>"}`, at most 1 KiB with its
   line feed. A name and a model are each 1 to 64 characters: letters,
   digits, the space (U+0020) and ``.,:;!?'’"-_()[]/&+#@*``; nothing else (no
   control, format, bidirectional or zero-width character, no combining
   mark, no other space). Another hello ends the pairing.
5. The page names the phone and shows its six digits (the topic `phones`,
   `Pairing.compare`), asking "Does your phone show 123 456?". The person
   confirms (`POST /api/v1/phones/pairing/confirm`) only when they are the
   same, or refuses (`DELETE /api/v1/phones/pairing`).
6. The home answers with one line of JSON and closes the connection:
   - `{"phone":"<p>","gen":1,"addresses":[...]}` when confirmed: the
     addresses for its later links, the home network's from the code, then
     the public name with port 443 when Remote Link gives the home one;
   - `{"refused":"refused"}` when the person refused;
   - `{"refused":"expired"}` when the code's 5 minutes ended first;
   - `{"refused":"taken"}` when another device tried the same code.

   Nothing else is served on a pairing connection; the phone opens its
   first link afterwards. A phone that hangs up, or sends anything more,
   ends the pairing.

**A second device.** When a connection names a code that another
connection has claimed, the pairing ends for everyone: the code's secret is
wiped, the first phone is told `taken`, the second is closed, and the page
says that another device used the code and that the person should start
again and check who is on their network.

**The pairing secret,** the phone's secret of generation 1: HKDF-SHA-512
with the code's secret as the input key, the pairing connection's exporter
value as the salt and `homesm-link-pairing-secret-v1` as the info, 32
bytes. Both ends compute it; it is never sent.

**What pairing trusts.** The page that shows the code and the numbers
travels in clear on the home network. Someone who can **read** the home
network can take the code and pair first, but cannot do it unnoticed: the
numbers on the page are theirs and differ from the owner's phone, or the
owner's phone says the code was already used and the pairing ends.
Someone who can **change** the home network's traffic still can pair a
device of their own, since they can change the page and its numbers too.

## The page on the phone

The app loads HomeSM's web UI through its link library's proxy on the
phone's loopback address. Cookies are not kept apart by port, so the page
must reach nothing else there: the web UI's content security policy holds
`connect-src 'self'` and `frame-src 'self'` as a requirement, with a test
that fails if either is loosened ([web UI](../development/ui.md)). A cookie
the page sets is the app's alone, and the link takes it off every request
in any case (below).

## A paired phone

What the home keeps of a phone, in `secrets.db`, outside every backup: its
id, its person, the name and model it gave, when it was paired, when it
last completed a link, the generation of its secret, the secret, and
while a move forward is not confirmed, the one before.

A request on a link is the phone's: a token of the kind `phone` whose id is
the phone's, with its person's rights, with no cookie and no sign-in. A
cookie or an `Authorization` header sent on a link is taken off the
request and read nowhere. `GET /api/v1/session` says `linked: true`. At
home it is at home; from outside it is away, as any visitor through the
relay, and post-quantum. A change made from a phone is recorded with its
person and the home it was made in.

**A phone makes no other credential.** These are refused over a link
(`403`), in any home's path (`/api/v1/homes/{home}/api/...` as well):

| Method | Path under `/api/v1` | What it would make |
|---|---|---|
| POST | `/session/sign-in` | a browser's session |
| POST | `/tokens` | a tool's token |
| POST | `/tokens/assistants` | an AI assistant's connection |
| POST | `/assistants/authorize` | an assistant's connection by OAuth |
| POST, DELETE | `/people/{id}/second-step` | the second step |
| POST | `/people/{id}/second-step/confirm` | the second step |
| POST | `/people/{id}/calendar-passwords` | a calendar app password |
| POST | `/calendars/{id}/feed` | a calendar's feed address |
| POST | `/installation/homes/{id}/invitations` | an invitation to a flat |
| POST | `/homes/codes` | a code that links another home |
| POST, DELETE | `/phones/pairing` | another phone's pairing |
| POST | `/phones/pairing/confirm` | another phone |
| PATCH | `/people/{id}` with `user` or `password` | a sign-in, a password |
| POST | `/people` with `user` or `password` | a person who signs in |

The phone is in its person's list of devices (`GET /api/v1/tokens`);
removing it there, or in Settings › Phones (`DELETE /api/v1/phones/{id}`),
or removing its person, deletes its entry and its secrets and ends its open
links and the event connections on them at once.

## The secret moves forward

- The phone asks on a completed link to move its secret forward once it is
  24 hours old: `POST /api/v1/phones/advance`, no body. The 24 hours are the
  phone's: the home accepts a move at any time, one at a time.
- Before asking, the phone computes the next secret: HKDF-SHA-512 with the
  secret this link used as the input key, this link's exporter value as the
  salt and `homesm-link-advance-v1` as the info, 32 bytes. It keeps it
  beside the old one, written where it keeps its secret before the request
  leaves: a phone that lost it after asking would link on with the old
  generation, which the home keeps as the one before, and could never move
  forward again (each move asked on that older link is `409`).
- The home moves forward only from its newest generation: a move asked on
  a link of an older generation is `409` (the phone links again). It writes
  the new secret, keeping the one before, and only then answers
  `{"generation": <the link's generation + 1>}`. On the answer the phone
  takes the new secret and forgets the old.
- Without the answer (lost, or the home stopped), the phone keeps both,
  and its next link names the new generation first: the home knows it when
  it wrote it. When the home does not know it (it stopped before the
  write), the phone links with the old generation and forgets the new one.
- The home keeps the secret before the newest until the phone completes a
  link with the newest, then wipes it. A phone that names a generation the
  home holds neither as its newest nor as the one before is closed after
  its first line and must be paired again.

## Other keys of the phone's secret

Each by HKDF-SHA-512 of the phone's current secret, an empty salt and its
own info, 32 bytes; designed, not built:

| Info | For |
|---|---|
| `homesm-link-notify-v1` | notifications from outside, through the notification relay |
| `homesm-link-beacon-v1` | the phone's beacon for presence |

## Limits

| | |
|---|---|
| The TLS handshake at home, the first line and the inside layer's handshake | 10 s together; through the relay 10 s for the inside layer, after the relay's own time for TLS |
| The first line | within 2 s of the TLS handshake |
| A pairing's hello | within those 10 s |
| Failed inside handshakes of one phone or code from one source | 5 within a minute, then that source is closed unanswered for that id until the minute has passed. A source is an IPv4 address or the first 64 bits of an IPv6 address: the peer's at home, the address the relay names from outside |
| Failed inside handshakes of one phone or code from every source together | 60 within a minute, then it is closed for everyone until the minute has passed |
| The count of failures | 1,000 entries; a full table lets entries whose minute has passed go first, then the oldest |
| Handshakes under way at once | 16 at home and 16 through the relay, each pool apart; one source holds at most 4 places of a pool, one more is closed at once |
| Links open at once (pairing connections count) | 64; 8 of one phone, whose ninth is closed after its first line like a refusal: a phone keeps its own links under 8 (HomeSM's app holds at most 7) |
| Phones | 100 a home, 10 a person |
| Pairings under way | 16, one a person (a new one ends the one before) |
| The first line; a line of pairing | 256 bytes; 1 KiB |
| A Noise message | 65,535 bytes |

Through the relay the visitors' own limits apply as well
([remote-access protocol](remote-access-protocol.md)).

## Values to test a client against

From the crate's tests, checked against OpenSSL through Node.js
(`crypto.hkdfSync("sha512", ikm, salt, info, n)`), with a secret of 32
bytes of `0x11` and an exporter value of 32 bytes of `0x22`:

| Derivation | Result |
|---|---|
| the pairing secret (the secret as the code's) | `42a11075095c8620806ca8be22b1df25172e86ae2056f827660b5413f16dd55d` |
| the Noise key of a link | `3d34c531e669ac609a7b1143046c6274e30bca385e412350279a38a53795605d` |
| the next secret | `312da2b421883f18f6a8053a2286046d4bb259a0e70155a2b32371576de352aa` |
| the notification key | `0c913ecd21bf878cbd9072870f9f7255cbb93db372cab4f979d55eded6de625e` |
| the beacon key | `1ad239795226462c8639479ed3008f4f25b6d60142ef4d26f297b84f63791a69` |
| the comparison code of a handshake hash of 64 zero bytes | `208771` |

The Noise handshake is tested against the published cacophony vector of
`Noise_NNpsk0_25519_ChaChaPoly_SHA512` and against the `snow` crate in
both roles (`crates/homesm-noise`).

## After a restore on the same machine

A restore keeps the home that was there in `before-restore-<time>/` in the
data folder ([running HomeSM](../running.md#backups-and-moving-to-another-machine)),
and that folder's `secrets.db` still holds the link key and the phones'
secrets as they were. The restored home has neither, and its phones are
paired again; whoever can read the data folder can read the old secrets
until that folder is removed, and with them open what was recorded of the
old phones' links, or act as those phones towards a home that still held
them. Remove the folder once the restore is known to be good.

## What nobody outside has reviewed

The inside layer, its binding to TLS, pairing, the comparison code and the
secret's moves are HomeSM's own composition of standard pieces (TLS 1.3,
its exporter, Noise, HKDF). Nobody outside HomeSM has reviewed them.
