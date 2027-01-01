# Dependencies

Every direct dependency of HomeSM, with its reason. The SMHUB's own
software, smhub-core, uses mostly the same crates.

## The policy

Something becomes a direct dependency only if all of these hold:

- it is widely used and maintained, and released as stable (no pre-release);
- it replaces a meaningful amount of code we would otherwise write and test;
- its licence is on the list in [`deny.toml`](../../deny.toml) (permissive
  licences only, so HomeSM stays distributable as one static program);
- it adds nothing to the program that we do not use: default features off,
  the needed ones listed.

Lock files (`Cargo.lock`, `package-lock.json`) are committed. `cargo deny`
checks advisories, licences and sources in every full run of
`tools/check.sh`, which also writes an SBOM and proves that every dependency
comes with the [licence text](ci.md#the-licence-texts) the packages carry, and
GitHub reviews what a pull request adds ([CI](ci.md#on-a-pull-request)). A
dependency is added in the same change as its row here. Maturity is judged by
adoption and maintenance, not by the version number: several standard Rust
crates are 0.x.

Aims: under 200 crates in the core's tree for the RISC-V target; fewer than
ten npm packages that reach the browser.

## The core and modules (Rust)

| Crate | Used for | Why it qualifies |
|---|---|---|
| `tokio` | the runtime, timers, Unix sockets, processes, signals | the standard Rust runtime; 1.x since 2020 |
| `mimalloc` (no default features: its version 3, through `libmimalloc-sys`, whose C the builder's C compiler builds; the musl builds only, and not the one for 32-bit ARM, where it asks for libatomic, which zig's toolchain does not have) | the program's allocator in the musl builds, an SMHUB's and the release programs for PCs, in every role: it keeps freed memory for reuse where musl's allocator gives it back and takes it again, which is most of a large message's processor time. Built with the settings of a small machine (`.cargo/config.toml`: room committed as it is used and reserved 32 MiB at a time, no transparent huge pages, no large pages); the core has the modules it starts from the program commit the pages of larger blocks as they fill (`crates/homesm-core/src/host.rs`), and the phones module's service files do the same for it, so that a module's memory cap counts what it uses. SQLite allocates apart, with musl's allocator | a widely used allocator, MIT, released since 2019 and maintained, and the Rust crate with it; it brings `libmimalloc-sys` and needs only `cc`, already in the tree. It costs memory: it holds a page for each size of block in use, about 0.7 to 1 MiB more `RssAnon` for the core and about 0.15 MiB for each module process, and 129 KiB of the RISC-V program; what it saves and costs on an SMHUB is measured with chat's bench (`tools/chat-bench/README.md`, "The allocator") |
| `axum` (on `hyper`), `tower-http` | the API, the event WebSocket, request limits and time-outs | from the Tokio project; used by smhub-core |
| `tokio-tungstenite` | the core's WebSocket client to modules, on Unix sockets, and to a linked home's event connection over TCP (the core's proxy and the module `homes`); the UniFi module's client of a console's two event WebSockets, on the kit's pinned TLS | the WebSocket implementation under axum's own |
| `futures-util`, `bytes` | streams and bodies | already pulled in by `axum` |
| `serde`, `serde_json` (with `preserve_order` in the core and the built-in modules, which brings `indexmap`) | every contract: rules, messages, the API; objects keep their order, so a set-up form shows its fields in the module's order. The shared crates (`homesm-base`, `homesm-protocol`, `homesm-modkit`) leave the feature to the program that links them: in zeesm it would change the key order its signatures depend on | the standard; 1.x since 2017; `indexmap` is the standard ordered map |
| `serde-saphyr` | reading the catalogue and device descriptions (YAML 1.2) | the same as smhub-core; stable 2.x on the maintained `saphyr` parser |
| `hyper` (client), `hyper-util`, `http-body-util` | HTTP to devices on the home network (WLED, Shelly, described devices, SLZB devices and SMHUBs); the core's and the module `homes`'s plain HTTP to a linked home (Multihome) | already in the program through `axum`; no second HTTP stack |
| `hyper` (server, http1), `hyper-util`, `http-body-util`, `bytes` in `homesm-modkit`, behind its feature `pictures`, and in the online services module | the still pictures of the camera, UniFi and Ring modules (`homesm_modkit::pictures`) and a voice's speech clips served on this machine's loopback address (`docs/contracts/module-protocol.md`, "Pictures" and "Speech clips"); the core passes a clip on to speakers through its own listener, with the `hyper` client above | the server half of the same `hyper` that `axum` runs on; nothing new in the tree |
| `hyper` (server, http1), `hyper-util` in the core; in its tests `rustls`, `tokio-rustls`, `tokio-yamux`, `rcgen`, `aws-lc-rs`, `homesm-tls`, `base64`, `getrandom` and `homesm-remote-link-proto` | the core's two listeners, the home's own and the tunnel door, are served with its HTTP/1 server and its timer for a request's head (`serving.rs`); a visitor's connection that the home's Remote Link connection decrypted is served on the core's own routes (`remote_link.rs`); the test of the Remote Link connection makes its own account service, relays, certificate authority and visitors from the protocol crate | the server half of the same `hyper` that `axum` runs on; the tests use what `homesm-remote-link` has already. Nothing new in the tree |
| `homesm-sim` in the core's tests | chat's test of a camera's still runs the simulated module in the test, over the module protocol: its doorbell takes the still and serves it on this machine's loopback address, as the camera module does (`chat/tests_pictures.rs`) | HomeSM's own simulated module, already in the program; nothing new in the tree |
| `rusqlite` (bundled SQLite) | `home.db`, `state.db`, history, statistics; the core's tests alone also turn on its `trace` feature, which brings no crate, to name the statements a step runs | thin binding over SQLite; since 2014 |
| `argon2`, `sha2`, `base64`, `getrandom` | password hashes, token hashes, ids; HTTP basic authentication to first-generation Shelly devices; the challenges, passes and password of a demo's door | RustCrypto; used by smhub-core |
| `nix` | socket credentials, users and their groups (the user a developer module runs as), resource limits for modules; the free space of the data folder (`statvfs`) and the file mask the core gives itself (`umask`), both feature `fs`, in the core; the question to Linux whether its clock is set (`adjtimex`, through its `libc`) in the core; a stop signal passed on to a new version of HomeSM on its first start (`kill`, features `signal` and `process`, in the core); this machine's network interfaces in the core: their addresses (`getifaddrs`) and a generic netlink socket for nl80211's Wi-Fi network name and signal (feature `net`, which brings `memoffset`, a macro crate already in the lock file through `uds_windows`; no netlink crate); serial ports in `homesm-serial`, the hub module's LTE modem and the P1 reader's cable to a smart meter: raw mode, the speed and the framing (data bits, parity, stop bits; termios, feature `term`), opened without becoming the controlling terminal, and a P1 cable's port held with an exclusive lock (`flock`), both `fs`; the tests' fake modem, fake meter and ports on a pseudo-terminal (`term`). No serial port crate: zeesm's `tokio-serial` would bring `serialport` and `mio-serial` for ports that need only termios, and the port is read through Tokio's reactor (`tokio::net::unix::pipe`); the phones module's rtnetlink socket for the kernel's neighbour table and its `getifaddrs` for the home's networks (feature `net`, Linux only) | the usual safe wrapper over Linux calls; the features add no crate but `memoffset` (`net`) |
| `tracing`, `tracing-core`, `tracing-subscriber` | logs; `tracing-core` in `homesm-modkit` for the module kit's own logger, which names the current span (`span::Current`, not re-exported by `tracing`) | from the Tokio project; `tracing-core` is the crate `tracing` is built on, already in every program that logs |
| `rustls`, `tokio-rustls` (`aws-lc-rs` provider, the rules from `homesm-tls`), `rustls-native-certs`, `hyper` (client), `hyper-util`, `http-body-util` in `homesm-remote-link` | the home's Remote Link connection ([remote access](../remote-access/README.md)): the tunnel to a relay (TLS 1.3, the relay accepted by its own key alone), the end of a visitor's TLS with the home's certificate, and HTTPS to the account service and to the certificate authority, with the machine's roots, read for each request and let go with it, and the ones `--extra-roots` named | the Rust TLS library, without OpenSSL, and the `hyper` the program already has; no new crate |
| `tokio-yamux` (no default features; `tokio-timer`) | the Remote Link connection: the streams inside a tunnel, one for the control messages and one for each visitor's connection | the yamux crate that sends keep-alive pings at an interval the caller sets and ends a tunnel whose ping is not answered, which the [protocol](../contracts/remote-access-protocol.md) asks for; it speaks Tokio's own I/O traits, so a stream goes straight into `tokio-rustls`. MIT; maintained (Nervos, part of `tentacle`; three releases in 2026). Its weak point is use: far fewer downloads than `yamux`, libp2p's crate, which was the first choice and cannot do this: it sends pings only to measure round-trip time, none on an idle connection, and has no call to send one. The frames it reads come only from a relay, inside TLS, after the relay proved its key. It brings `tokio-util`, `nohash-hasher` and `futures` whole (`futures-channel`, `futures-executor`, `futures-macro`) |
| `instant-acme` (no default features; `aws-lc-rs`, `time`) | the Remote Link connection: ordering the home's certificate (ACME, RFC 8555) with an account of the home's own, the name proved with TLS-ALPN-01, and the authority's renewal information (RFC 9773, the feature `time`) | a small ACME client from a rustls maintainer, Apache-2.0, widely used. Without its default features it has no TLS, no HTTP client and no reactor of its own: its requests go out through the link's HTTPS client (its `HttpClient` trait), and `aws-lc-rs` signs for the account key (ECDSA P-256). Its `aws-lc-rs` feature switches `rcgen` on, used or not |
| `rcgen` (no default features; `aws_lc_rs`) | the Remote Link connection: the certificates the home writes itself: the self-signed one around the hub key, which it presents to a relay; the request for its public certificate, signed with the certificate key (ECDSA P-256, made at home); the answer to the authority's TLS-ALPN-01 check, with the `acmeIdentifier` extension (RFC 8737). In the core's tests it is also the certificate authority | from the rustls project, MIT or Apache-2.0; `instant-acme` brings it into the tree in any case. With it come `yasna`, `pem` and `time` (with `time-core`, `deranged`, `num-conv`, `powerfmt`): a date library is in the tree through it, and is used for the dates of certificates only |
| `hmac` | the Noise handshake's HKDF in `homesm-noise` (the ESPHome module's encrypted connection, the app's link); the core's second step for signing in: TOTP (RFC 6238) is HMAC-SHA1 | RustCrypto, the standard implementation; widely used |
| `x25519-dalek` (features `zeroize`, `static_secrets`) | `homesm-noise`, the Noise pattern of the ESPHome module's encrypted connection and of the app's link: the key exchange | dalek, the standard X25519 crate; widely used |
| `chacha20poly1305` (feature `alloc`) | `homesm-noise`, the Noise pattern of the ESPHome module's encrypted connection and of the app's link: the cipher | RustCrypto, the standard implementation; widely used |
| `zeroize` and `sha2` in `homesm-noise`; `snow` in its tests only | `zeroize` wipes the Noise handshake's keys, chaining key and pre-shared key; `sha2` is its hash, SHA-256 for ESPHome and SHA-512 for the app's link. `snow` (0.10, Apache-2.0 or MIT, with its RustCrypto resolver and without its feature `std`, which would turn on ring) is a second implementation of the Noise Protocol Framework: the tests run both roles of `Noise_NNpsk0_25519_ChaChaPoly_SHA256` and `_SHA512` against it, beside the cacophony vectors it ships | `zeroize` and `sha2` are in the program already. `snow` is never in a program: as a development dependency it brings `blake2`, `aes-gcm` and `curve25519-dalek`'s older versions into the test tree only; `cargo deny` reports their duplicate versions as warnings |
| `rustls` (features `aws_lc_rs`, `std`, `tls12`; not `prefer-post-quantum`: the order of the key exchanges is `homesm-tls`'s alone), `tokio-rustls` | the Hue module's HTTPS to the Hue Bridge, with its own check of the bridge's certificate (`docs/modules/hue.md`); the online services module's HTTPS to the services; the SMLIGHT module's HTTPS to an SMHUB, its certificate pinned (`docs/modules/smlight.md`); every TLS connection of the program, with the rules of `homesm-tls` | as for the home's own HTTPS above: the Rust TLS library, without OpenSSL; brings `aws-lc-rs`, `rustls-webpki`, `rustls-pki-types`, `untrusted` |
| `homesm-tls` | the rules of every TLS connection, by the kind of link: the provider, the protocol versions, the key exchanges and the cipher suites, and whether an agreed key exchange is post-quantum ([security](security.md#what-protects-connections)) | HomeSM's own crate, on `rustls` alone; nothing new in the tree |
| `aws-lc-rs` (no default features; `aws-lc-sys`) | the program's cryptography library: rustls's provider, with the hybrid key exchange X25519MLKEM768; the Tuya module's AES-128-GCM of the local protocol 3.5 and of the device-sharing API's bodies, and its HMAC-SHA256 of 3.4's frames, the session handshake and the API's signatures; the FRITZ!Box module's sign-in from FRITZ!OS 7.24 on (PBKDF2 with HMAC-SHA256); the Roborock module's HMAC-SHA256 of its cloud's Hawk signatures. Its interface is ring's | Amazon's binding of AWS-LC, a fork of BoringSSL kept by AWS, Apache-2.0 or ISC, widely used and maintained, and rustls's default provider. It is the one provider of rustls with the hybrid key exchange, which exists in no other library the program could take: that is why HomeSM pays for a second library in C (see below). The builder's C compiler builds it for every target, with its assembly where it has some (none for RISC-V); for Windows its assembly is built from source by `nasm` |
| `socket2` (feature `all` on Linux for the phones module, otherwise no features) | TCP keep-alive on the Hue Bridge's event stream, which sends nothing while the home is quiet; SSDP in `homesm-modkit`: the socket on port 1900 shared with other programs (`SO_REUSEADDR`); the Shelly module's CoIoT socket on port 5683, shared the same way; the phones module's `AF_PACKET` socket for the ARP arrival listener (`Domain::PACKET`, Linux only), whose frames are read through `nix` so no `unsafe` is used; the network tools' unprivileged ICMP echo socket (`Type::DGRAM` with `Protocol::ICMPV4` or `ICMPV6`); TCP keep-alive on the UPnP module's control connection to a Denon or Marantz receiver | from the rust-lang project; already in the tree through `tokio`; the standard crate for socket options. The `all` feature only unlocks platform-specific constructors and methods (`Domain::PACKET`); it adds no dependency |
| `quick-xml` (no default features), in `homesm-modkit` behind its feature `xml`, and in the FRITZ!Box module and `homesm-dav` | the module kit's reader (`homesm_modkit::xml`): the camera module's ONVIF answers and discovery, and the UPnP module's XML: descriptions, SOAP answers, GENA events, DIDL-Lite metadata, read in one pass; escaping what it sends; the FRITZ!Box module's TR-064 SOAP and AHA-HTTP device list | the most used Rust XML parser, MIT, maintained since 2016; a pull parser that keeps nothing of a document and expands no entity a document declares; its only dependency, `memchr`, is already in the program |
| `rustls-native-certs` | the root certificates `rustls` checks online services against (the online services module), and a camera's picture address whose certificate is checked (the camera module): the machine's own store | from the rustls project; the usual way rustls programs read the system's roots |
| `miniz_oxide` (feature `with-alloc` only) | gzip bodies from online services: MET Norway asks every client to accept them; UniFi Protect's deflated update packets | the pure-Rust deflate behind `flate2`, widely used; MIT, Zlib or Apache-2.0 |
| `prost` (no default features; `derive`, `std`) | protocol buffers, for devices whose messages are protocol buffers: the Cast module's `CastMessage` and the TV module's Android TV Remote messages. Messages are Rust structs written by hand with prost's derive: no build script, no `protoc`, no generated files | the most used protocol buffers crate for Rust, from the Tokio project, Apache-2.0; it writes and reads the encoding the specification fixes (varints, field keys, required fields of version 2), which every module whose devices speak protocol buffers would otherwise write and test again. Its derive (`prost-derive`) and what that needs (`anyhow`, `itertools`, `either`; `syn`, `quote`, `proc-macro2` are already there) run only while building; the program holds `prost` itself, on `bytes`, which it already has |
| `zbus` (no default features; `tokio`, `object-manager`; Linux only) | the Bluetooth module's D-Bus: calls to BlueZ, its signals, and the advertisement monitor BlueZ calls back (`docs/modules/bluetooth.md`) | the pure-Rust D-Bus library, MIT, released since 2019 and widely used, now at 6.x; no C library (`libdbus`) to cross-build. It brings 15 crates into the RISC-V tree (`async-trait`, `endi`, `futures-io`, `hex`, `linux-raw-sys`, `ordered-stream`, `rustix`, `serde_repr`, `uuid`, `winnow`, `zbus_macros`, `zbus_utils`, `zcheapstr`, `zruntime` and itself); its proc macros run only at build time |
| `aes`, `ccm` (no default features) | the Bluetooth module: AES-CCM of encrypted BTHome and Xiaomi advertisements | RustCrypto, the standard implementations, beside `chacha20poly1305` above and on the same `aead` and `cipher`; they bring `ctr` and `cpubits` |
| `homesm-noise`, `homesm-tls`, `rustls`, `tokio-rustls`, `aws-lc-rs`, `rcgen`, `zeroize`, `serde`, `serde_json`, `base64`, `getrandom`, `hyper` (client), `hyper-util`, `http-body-util`, `bytes` in `homesm-link`; `homesm-link` in the core and in `homesm-remote-link`, and `tokio-rustls` in the core | the app's link ([app's link](../contracts/app-link.md)), both ends: the link key's self-signed P-384 certificate (`rcgen`) and its pin (SHA-256 of `aws-lc-rs`), TLS with the Own rules, the inside layer (`homesm-noise`), every HKDF-SHA-512 derivation and the constant-time comparisons (`aws-lc-rs`), secrets wiped (`zeroize`), the pairing code and the preface line (`serde_json`, `base64`), the phone's HTTP through the link (`hyper`'s client); the core ends the link's TLS at home (`tokio-rustls`), and Remote Link's visitors take the link's ALPN name and exporter value from it. `tools/link-client`, outside the workspace and never in a release, takes `homesm-link`, `tokio` and `serde_json` | all are in the program already; nothing new in the tree |
| `homesm-link`, `tokio`, `tokio-rustls`, `aws-lc-rs`, `zeroize`, `serde`, `serde_json`, `getrandom` and `jni-sys` (0.4, no default features) in `homesm-link-android`; in its tests `homesm-core`, `tokio-tungstenite` and `futures-util` | the Android app's end of the app's link, a shared library the app loads (`libhomesm_link_android.so`, built for `arm64-v8a` and `armeabi-v7a` by `packaging/android-link.sh`, never in a release of HomeSM itself): pairing, the link and the secret moving forward through `homesm-link`; the file a paired phone keeps, sealed with AES-256-GCM, and the constant-time check of the start's secret (`aws-lc-rs`); a proxy on the phone's loopback address and its own runtime (`tokio`); the type of a link's connection (`tokio-rustls`). `jni-sys` is the C interface of the Java Native Interface (`jni.h`) as Rust types and nothing else: the library's eleven JNI functions read and write strings, a byte array and a boolean through it by hand, in one module allowed `unsafe` (`src/jni.rs`). Its tests run a core in the test and pair with it, and open a WebSocket through the proxy | `jni-sys` (Apache-2.0 or MIT, from the jni-rs project, the binding every Rust JNI crate is built on) brings only `jni-sys-macros`, a proc macro that runs while building; the `jni` crate above it would bring a dozen crates for nine functions. The rest is in the program already |
| `aws-lc-rs`, `zeroize` (feature `alloc`) in Remote Link's protocol crate `homesm-remote-link-proto` | the keys of Remote Link ([remote-access protocol](../contracts/remote-access-protocol.md)): the pairs of the home and of a relay, ECDSA P-384 with ML-DSA-65, which sign their calls to the account service and prove a tunnel; the service's keys, ECDSA P-384 with ML-DSA-65 or ML-DSA-87 as the key list names them, checked on licence tokens, signed answers and the signed list of keys; `zeroize` wipes the bytes of a secret key the crate hands out (its PKCS#8 form) when they are dropped | `aws-lc-rs` is the program's one cryptography library, with ECDSA and ML-DSA in its stable interface, so the protocol needs no second one; `zeroize` (RustCrypto, Apache-2.0 or MIT, no dependencies of its own with `alloc` alone) is in the tree already through `x25519-dalek`. Neither adds a crate |
| `md-5` (no default features) | the Tuya module: MD5 in the device-sharing API's signature key, as Tuya fixes it; the camera module: HTTP digest authentication with MD5 (`docs/modules/camera.md`); the SMLIGHT module: SLZB-OS's Digest sign-in (`docs/modules/smlight.md`); the FRITZ!Box module: TR-064's digest authentication and the box's sign-in before FRITZ!OS 7.24 (`docs/modules/fritz.md`) | RustCrypto, the standard implementation, on `digest`, which the program already has; one crate |
| `aes` (no default features) | the Tuya module: AES-128 ECB of the local protocol 3.3 and 3.4 | as for the Bluetooth module above |
| `sha1` 0.11 (no default features) | the camera module: ONVIF's WS-UsernameToken, whose password digest is SHA-1 (`docs/modules/camera.md`); the core's second step for signing in, with `hmac` | RustCrypto, the standard implementation. 0.11 is on `digest` 0.11, as `hmac` 0.13, `sha2` 0.11 and `md-5` 0.11 are, so the program's own hashes and MACs share one `digest`; `hmac` 0.13 does not take `sha1` 0.10, which is on `digest` 0.10. The WebSocket handshake of `axum` and `tungstenite` keeps `sha1` 0.10 and `digest` 0.10 in the program until they move to 0.11 |
| `tower` (feature `util`) | the core's undo: the request that puts a version back is sent through the API's own router (`ServiceExt::oneshot`), so it has that request's rights and checks | from the Tokio project; already in the program through `axum`, with the same feature, so it adds no code |
| `rsa` (no default features; `encoding`, `pkcs1v15`) | the TV module's one RSA key, made once: its certificate for Android TVs, which pair with the RSA key itself (`docs/modules/tv.md`); the LG ThinQ module's client key for LG's push service, made once per sign-in, whose certificate request `aws-lc-rs` signs (SHA-512); `aws-lc-rs`, through rustls and `homesm-tls`, loads those keys, checks them and makes every signature. The TP-Link module's keys (1024 bits): one per Tapo passthrough handshake, which decrypts only the device's answer to it (PKCS#1 v1.5) and is then dropped, and one per search for the public key TP-Link's port-20002 probe carries (`docs/modules/tplink.md`) | RustCrypto, the standard pure-Rust RSA crate, MIT or Apache-2.0, maintained; 0.10 or newer, whose big numbers (`crypto-bigint`) take the same time whatever they hold: 0.9 had the advisory RUSTSEC-2023-0071 ("Marvin", the timing of its private-key operations). Its random numbers are the system's, through `getrandom` (`sys_rng`). It brings `crypto-bigint`, `crypto-primes`, `pkcs1`, `pkcs8`, `spki`, `der`, `pem-rfc7468`, `base16ct`, `serdect` and `signature` with it |
| `hyper`, `hyper-util`, `http-body-util`, `bytes`, `rustls`, `tokio-rustls`, `rustls-native-certs`, `miniz_oxide` in `homesm-modkit`, behind its feature `https` (`rcgen` in its tests, for a server over HTTPS on this machine) (off unless a module or the core turns it on) | the module kit's HTTPS client (`homesm_modkit::https`), shared by the modules that reach services on the internet (online services, messages) and by the core for the maps' tiles and address searches, from three named hosts ([maps](../maps.md)): any method and body, gzip (or a gzip answer passed on as it came, for a map tile), the machine's roots, a connection of its own for a WebSocket or SMTP, an answer read as it arrives for a stream held open (ntfy's JSON stream); and `homesm_modkit::local`, HTTP to machines on the home network (UniFi consoles, FRITZ!Boxes, a NAS, AdGuard Home) plain or over TLS with the certificate pinned when the machine was added, every response header kept, a connection kept open for a machine asked every second (HomeWizard's P1 meter). zeesm, which links the kit, does not turn it on and gets none of them | the crates above, with the features above; nothing new in the tree |
| `homesm-modkit` with its feature `https`, and `tokio-rustls` in the module for described devices; `rcgen` and `rustls` in its tests | a described device over HTTPS ([described devices](../modules/described.md)): the kit's `local` verifier for the certificate an entered address showed when it was added, and its root connector for a host written out, with the module's own resolution and connection (no redirect, no connecting by name); `tokio-rustls` for the handshake's server name. The tests, and the real run's container (`examples/device.rs`), make a plug over HTTPS with certificates of their own | already in the program through the kit and the other modules; no new crate |
| `tokio-tungstenite`, `futures-util`, `base64` in the messages module (`base64` also in the home servers module, for AdGuard Home's basic authentication) | Slack's Socket Mode, a WebSocket client on the kit's TLS connection; SMTP's login, email bodies and an ntfy login in base64. Its own SMTP client and MIME, about 300 lines, instead of `lettre` (MIT or Apache-2.0, mature): `lettre` 0.11.23 with Tokio, rustls and the machine's roots has 69 crates in its tree and brings `async-trait`, `email-encoding`, `email_address`, `fastrand`, `httpdate`, `idna` (with the ICU crates under it), `mime`, `nom`, `quoted_printable` and `url` with it, for plain text to a few addresses (read with `cargo tree` on 2026-11-07); `rustls` and `tokio-rustls` also make the tests' fake mail server | already in the tree; no new crate |
| `tokio-tungstenite`, `futures-util`, `base64` in the InfluxDB export module | the core's event connection, read with a token as any tool reads it; InfluxDB 1's basic authentication | already in the tree; no new crate |
| `winsafe` (no default features; `advapi`, `gui`, `shell`), on Windows only | the icon next to the clock on a Windows PC, its menu, the boxes HomeSM asks and tells in, and the entry that starts it with Windows (`crates/homesm/src/tray`) | Windows' own functions behind safe Rust, so HomeSM needs no unsafe code for them; MIT, since 2019, released every few months and among the much used crates; it brings no other crate. Its window runs the messages of Windows, which the tray crates leave to the program |
| `qrcode` (no default features) | the QR codes of set-up steps: the core makes the code of a step's text with the crate and writes it as an SVG path of its own, one rectangle per run of dark modules (`crates/homesm-core/src/qr.rs`); the UI shows it as an image | the most used QR encoder for Rust (25 million downloads, 7.5 million in the last 90 days, read on crates.io on 2026-11-08), MIT or Apache-2.0, released since 2014; it encodes the fixed ISO/IEC 18004 standard and is passively maintained. Without its default features it has no dependencies: neither `image` nor its own SVG writer, which draws every module as a rectangle of its own. It and the code that writes the SVG make the SMHUB program (riscv64, release) 43 KiB larger |
| `serde`, `serde_json` in `homesm-lists` | the two lists a home fetches: the channel documents of updates ([update files](../contracts/update-files.md)) and the marketplace's catalogue ([marketplace](../contracts/marketplace.md#the-catalogue)), read and held to their rules. The crate has no network, no clock and no cryptography: whoever fetches a file hashes it and passes the result | already in the program; no new crate |
| `rustls` in `homesm-core`; in its tests also `tokio-rustls`, `homesm-tls`, `aws-lc-rs` | HomeSM's own update ([running HomeSM](../running.md#updates-of-homesm)): the connections are the kit's HTTPS client, with the root certificates of `--extra-roots` beside the machine's. The tests serve channel files and a release over TLS from a local server with a test-only certificate (`tokio-rustls`). A release file is held against its SHA-512 with `sha2`. The release's archive is unpacked by the update's own reader of gzip and tar, about 300 lines on `miniz_oxide`, in place of `flate2` and `tar`, which the tree does not hold | already in the program through the kit's HTTPS client; no new crate |
| `base64`, `rustls`, `serde-saphyr` in the core; `aws-lc-rs`, `homesm-tls`, `rustls`, `tokio-rustls`, `axum`, `tower` as test dependencies of the program | the marketplace ([API](../contracts/api.md#the-marketplace)) and the file of `--extra-roots`, which is read once for the update, the marketplace and the Remote Link connection alike (`roots.rs`): its certificates are read from PEM with `base64`, and each is parsed with `rustls` when the program starts, as the connections will take it, so that a block that is no certificate stops the start; a device description's id is read from its YAML with `serde-saphyr`, the crate the module for described devices reads it with. The whole program's test of the marketplace serves a catalogue over HTTPS from the test (`rustls`, `tokio-rustls`), with checksums made with `aws-lc-rs`, and asks the core through its router (`axum`, `tower`) | all in the program already, so they add no crate. An item's file is read by the core's own reader of plain tar archives, about a hundred lines, in place of the `tar` crate, which would bring `filetime` and `xattr` to read plain files from memory |

Not used, on purpose: an ORM; a JSON Schema library in the core (contracts are
Rust types with `deny_unknown_fields`, tested against the schemas and their
examples); an expression or script engine (rules are typed trees evaluated by
our own code); a date library of our choosing (instants are milliseconds; the
OS's `zoneinfo` gives time zones; the sun's position is our own small
function; `time` is in the tree only because `rcgen` writes certificate
dates with it); a
command line framework (the roles are parsed by hand, `crates/homesm/src/main.rs`);
an HTTP client library in the core (its requests for the maps go through the
module kit's client above, our own on `hyper`).

The local MCP server ([contracts/mcp.md](../contracts/mcp.md)), which is in
testing, uses no MCP library: the few methods it answers are the core's own
code on `axum` and `serde_json`. The official Rust SDK, `rmcp` (3.5), would
add `chrono`, `schemars`, `uuid`, `rand`, `futures`, `tokio-util`,
`tokio-stream`, `sse-stream`, `async-trait`, `thiserror` and its own macros to
the core's tree, a date library and a JSON Schema library among them. The
official MCP inspector is not one of the tools either: it comes from npm at
run time; the server is tested in Rust and against a running core with `curl`.

**Root certificates for HTTPS to online services** are the machine's own,
read with `rustls-native-certs`: `/etc/ssl/certs` on Linux (the SMHUB's
firmware is built with the `ca-certificates` package), the certificate
store on Windows. `webpki-roots`, Mozilla's list built into the program, is
not used: its licence (CDLA-Permissive-2.0) is not on the list in
`deny.toml`, it would carry the whole list in every copy of the program,
and the list would change only with HomeSM's releases, where the machine's
follows the machine's own updates. The roots are read when a module's
requests are due and let go when they are done, so they hold no memory
between requests; a module that keeps a connection open to hear answers
(the messages module) holds them while it listens.

**One cryptography library, `aws-lc-rs`.** The hybrid key exchange
X25519MLKEM768, which every TLS link of HomeSM's own and every client to the
internet offers first ([security](security.md#what-protects-connections)),
exists in rustls only on its `aws-lc-rs` provider; ring has no ML-KEM. (A
link between homes, Multihome, is plain HTTP and has no TLS of its own:
[security](security.md#what-protects-links-between-homes).) So the
program's cryptography is `aws-lc-rs` alone, a library in C built by the
builder's C compiler for every target: rustls's provider, the modules that
call cryptography directly and Remote Link's keys
(`homesm-remote-link-proto`). No crate of the program uses ring, and `cargo
tree -i ring` finds it nowhere; `Cargo.lock` still names it under
`rustls-webpki`, whose feature `alloc` names `ring?/alloc`: Cargo writes the
optional dependency of such a weak feature into the lock file although
nothing turns it on, and nothing builds it. What it costs, measured on the
release programs against the same program with ring alone and Ed25519
signatures (main c7dcdb3c): the Linux x86-64 program is 1,241,712 bytes
larger (54,854,648 bytes against 53,612,936, 2.3 %) and the SMHUB's RISC-V
program 998,256 bytes larger (48,641,168 against 47,642,912, 2.1 %; release
builds of 4 December 2026), with Remote Link's post-quantum signatures and the
app's link with its Noise layer in the same figures, which are at most what the
library itself costs.

**The Windows build** of `aws-lc-rs` takes its assembly from source:
`nasm` is in the builder image, and `AWS_LC_SYS_PREBUILT_NASM=0` refuses the
ready-made objects its package carries. It is built with
`AWS_LC_SYS_NO_JITTER_ENTROPY_x86_64_pc_windows_gnu=1`, set in the builder
image: that leaves out the library's CPU-jitter source of randomness
(jitterentropy), which does not build with the builder's Windows tools
(zig and MinGW); the library then seeds its random numbers from the operating system
alone, as on every other target. The library documents the switch and does
not promise to keep it.

The TV and LG ThinQ modules' RSA keys still come from the `rsa` crate.
`aws-lc-rs` makes RSA keys too, so making them there would take `rsa` and
the crates it brings out of the tree; that is not done. The key is never made by
arithmetic of our own: big numbers, prime tests and key assembly are for a
mature library to get right.

## The web UI (npm packages that reach the browser)

| Package | Version | Used for | Why it qualifies |
|---|---|---|---|
| `preact` | 10.29.8 | components | stable for years; about 5 KB; the same as smhub-core |
| `@preact/signals` | 2.11.4 | state | from the Preact project |
| `wouter-preact` | 3.13.0 | routing | small, maintained, widely used |
| `leaflet` | 1.9.4 | the maps ([maps](../maps.md)): moving and zooming, the pin, the controls; the tiles are drawn by HomeSM's own vector-tile reader and painter (`ui/src/map/`) | the most used web map library, since 2011, BSD-2-Clause, no dependencies; the map's whole part, Leaflet with its stylesheet and HomeSM's reader and painter, is 54 KB gzip-compressed, loaded only by a page that shows a map. `protomaps-leaflet`, which draws vector tiles, was not taken: it brings about twelve packages more |

Icons are the UI's own inline SVG; no icon package is used. The rule editor
uses no editor library
([architecture.md, "The rule editor"](../architecture.md#the-rule-editor)).

## Tools (never on a machine that runs HomeSM)

| Tool | Version | Used for |
|---|---|---|
| Rust (`rustc`, `cargo`, `clippy`, `rustfmt`) | 1.99.1 | building, lints and formatting of every crate |
| `typescript`, `vite`, `@types/node`, `@types/leaflet` | 5.9.3, 7.3.8, 24.19.2, 1.9.22 | building the UI |
| `openapi-typescript` | 7.13.0 | the UI's types from `contracts/api/openapi.yaml` |
| `js-yaml` (in `ui`) | 4.3.3 | the UI's tests, which read the contract; `openapi-typescript` brings the same one |
| `ajv`, `ajv-formats`, `js-yaml` | 8.20.0, 3.0.1, 4.3.3 | the contract check; `ajv` also holds the compiled holidays to their schema |
| `smol-toml` (in `tools/contracts`) | 1.9.1 | reading the countries' holidays files (`tools/holidays/`) |
| python-holidays, from PyPI, by its SHA-256 | 0.112.dev20261230035700 | the comparison of the holidays and the seeding of files (`tools/holidays/`), in Docker, by hand; not in the builder image |
| Node.js, no package | 24 | the release tool (`tools/release/`) and the jobs' programs ([`.github/`](../../.github/)): SHA-512 checksums are Node's own (`node:crypto`), the tests Node's own runner (`node --test`). Node.js 26 follows when the web UI's tools are checked on it |
| GitHub's command line (`gh`) | GitHub's machines' own | the workflows' questions to GitHub: releases, provenance, the pull request of the subsystems ([`.github/`](../../.github/)) |
| `cargo-zigbuild`, zig | 0.24.1, 0.13.0 | cross-building for RISC-V, x86-64, ARM 64-bit, ARM 32-bit and Windows |
| `nasm` | Debian 12's, 2.16 | assembling `aws-lc-rs`'s assembly for Windows from its source |
| The Android NDK | r29, checked against Google's SHA-256 | building for Android (64-bit and 32-bit ARM, API level 26 and newer): its clang compiles the C parts and links |
| Gradle, from the image `gradle:8.14.6-jdk17-noble`, pinned by digest; Android's SDK | 8.14.6; build tools 36.0.0 | building the app HomeSM Server on GitHub ([`.github/android-build.sh`](../../.github/android-build.sh)) and signing it ([`packaging/android-sign.sh`](../../packaging/android-sign.sh)); not in the builder image |
| Xcode's command line tools, on a Mac | GitHub's `macos-15` image | building for macOS (`packaging/macos.sh`); not in the builder image |
| The Rust image `rust:1.99.1-alpine`, pinned by digest | 1.99.1 | the image's health check program, in the release's image build ([`packaging/Dockerfile.release`](../../packaging/Dockerfile.release)) |
| `cargo-deny` | 0.20.2 | advisories, licences, sources |
| `cargo-cyclonedx` | 0.5.10 | the SBOM |
| `actionlint`, with `shellcheck`, from the image `rhysd/actionlint` | 1.7.12 | checking the workflow files, in Docker outside the builder; pinned in [`.github/check-workflows.sh`](../../.github/check-workflows.sh) ([checks and releases](ci.md#checking-the-workflow-files)) |

All of them are pinned in the builder image
([`packaging/Dockerfile.build`](../../packaging/Dockerfile.build)), in the
lock files or where their image is named, but for four that come with GitHub's
machines: the AWS command line, `gh`, Android's SDK and Xcode.

**The Docker image** ([`packaging/Dockerfile`](../../packaging/Dockerfile),
and [`packaging/Dockerfile.release`](../../packaging/Dockerfile.release) for a
release) carries two things beside HomeSM and its web UI:

- **The health check's program,** `/bin/homesm-health`
  ([`packaging/image-health.rs`](../../packaging/image-health.rs)): one file
  of Rust that uses the standard library and no crate, built as a static
  program with the pinned compiler: by `packaging/image.sh` in the builder,
  and for a release in the Rust image above. It asks HomeSM for
  `/api/v1/health` and can do nothing else. No BusyBox, and no other tool that
  answers to more than one name, is in the image: any process in the container
  could start such a tool as a shell.
- **The root certificates** of the modules that reach services over HTTPS:
  the bundle of Alpine Linux 3.24.4 (`ca-certificates-bundle`, Mozilla's
  list).

Alpine is only the stage that gathers the files, and nothing of it runs in
the image, which has no shell. The stage's base image is named by its digest
in the Dockerfile and nothing is installed into it, so two builds of one
commit gather the same files; a newer bundle is taken by changing the digest.

**The compiler** is Rust 1.99.1, pinned in `rust-toolchain.toml` and in the
builder image `homesm-build:4`: every build, check and package uses it. The
crates' `rust-version` is 1.99, the line they are built and tested with, so it
names no older compiler that nothing checks. It is also zeesm's MSRV: zeesm's
Zigbee module builds `homesm-base`, `homesm-protocol` and `homesm-modkit` in
one Cargo build with zeesm's own crates, which need 1.99, and zeesm's release
builder (`zeesm-release-builder:1.99.1`) has the same compiler, so one
compiler builds and checks both, and both meet its lints once. A point release
of a stable Rust line fits priority 1: Rust's stability promise keeps code that
builds on an earlier stable compiler building on a later one. The compiler
changes together with the builder image's tag and this page, and then in each
subsystem, with its [`homesm-kit/`](ci.md#what-a-subsystem-has-of-homesm).
