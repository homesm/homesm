# Fixtures of the protocol crate's tests

`node-cross-check.mjs` checks the crate against a second implementation, Node.js 24 with OpenSSL inside: `node node-cross-check.mjs make` writes `node-signed.json` (keys Node made and their signatures, which `tests/vectors.rs` verifies with the crate); `HOMESM_WRITE_CRATE_SIGNED=1 cargo test -p homesm-remote-link-proto --test vectors` writes `crate-signed.json`, which `node node-cross-check.mjs verify` checks with Node. Every key here is a test key that nobody may trust.
