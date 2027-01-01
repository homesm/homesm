//! The crate against a second implementation: Node.js 24, with OpenSSL
//! inside (`tests/fixtures/node-cross-check.mjs`).
//!
//! - `node-signed.json` holds keys Node made and their signatures of a tunnel
//!   proof, a signed call (both halves over one RFC 9421 base Node wrote), a
//!   licence token and a signed list of keys, and the pairs' thumbprints as
//!   Node worked them out. The crate verifies every one of them, and refuses
//!   each when one byte of what was signed changes.
//! - The other way round, `HOMESM_WRITE_CRATE_SIGNED=1` makes this file write
//!   `crate-signed.json`: keys the crate made and their signatures, which
//!   `node node-cross-check.mjs verify` checks with Node.
//!
//! No NIST ACVP vectors are kept here. NIST's ACVP server
//! (<https://github.com/usnistgov/ACVP-Server>, commit c719d09b, 2026-12-01) has
//! none that fit this crate's verification functions:
//! `ECDSA-SigVer-FIPS186-5/internalProjection.json` has no P-384 group with
//! SHA2-384 (its P-384 groups are SHA2-256, SHA2-512, SHA2-512/256, SHA3-256,
//! SHA3-512, SHAKE-128 and SHAKE-256). `ML-DSA-sigVer-FIPS204` has one ML-DSA-65
//! case (external, pure) with an empty context, tcId 40, which must fail.
//! `aws-lc-rs` takes no context.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use homesm_remote_link_proto::httpsig;
use homesm_remote_link_proto::jws::Jws;
use homesm_remote_link_proto::key::{EcPublicKey, MlDsa, MlPublicKey, PublicPair, SigningPair};
use homesm_remote_link_proto::keylist::{self, RootKey, SignedList};
use homesm_remote_link_proto::licence;
use homesm_remote_link_proto::service::{Alg, SigningKey};
use homesm_remote_link_proto::tunnel::{self, Role};
use serde::Deserialize;
use serde_json::{Value, json};

fn fixtures() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

#[derive(Deserialize)]
struct NodeSigned {
    about: String,
    home: NodePair,
    relay: NodePair,
    proof: NodeProof,
    call: NodeCall,
    token: Jws,
    roots: Vec<RootKey>,
    list: SignedList,
}

#[derive(Deserialize)]
struct NodePair {
    ec: String,
    ml: String,
    thumbprint: String,
}

#[derive(Deserialize)]
struct NodeProof {
    exporter: String,
    statement: String,
    proof: String,
}

#[derive(Deserialize)]
struct NodeCall {
    target_uri: String,
    body: String,
    content_digest: String,
    signature_input: String,
    signature: String,
}

impl NodePair {
    fn pair(&self) -> PublicPair {
        let pair = PublicPair::new(
            EcPublicKey::from_base64url(&self.ec).unwrap(),
            MlPublicKey::from_base64url(MlDsa::Dsa65, &self.ml).unwrap(),
        )
        .unwrap();
        // Node worked the thumbprint out by the contract's words; so did the crate.
        assert_eq!(pair.thumbprint().as_str(), self.thumbprint);
        pair
    }
}

fn node() -> NodeSigned {
    let text = std::fs::read_to_string(fixtures().join("node-signed.json")).unwrap();
    let doc: NodeSigned = serde_json::from_str(&text).unwrap();
    assert!(doc.about.starts_with("TEST ONLY"));
    doc
}

#[test]
fn a_tunnel_proof_node_made_verifies() {
    let doc = node();
    let (home, relay) = (doc.home.pair(), doc.relay.pair());
    let exporter: [u8; 32] = (0..32)
        .map(|i| u8::from_str_radix(&doc.proof.exporter[2 * i..2 * i + 2], 16).unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let statement = tunnel::proof_statement(Role::Home, &home.thumbprint(), &relay.thumbprint(), &exporter);
    assert_eq!(statement, doc.proof.statement.as_bytes());
    tunnel::check_proof(
        &home,
        home.ec(),
        &doc.proof.proof,
        Role::Home,
        &home.thumbprint(),
        &relay.thumbprint(),
        &exporter,
    )
    .unwrap();
    let mut other = exporter;
    other[0] ^= 1;
    assert_eq!(
        tunnel::check_proof(
            &home,
            home.ec(),
            &doc.proof.proof,
            Role::Home,
            &home.thumbprint(),
            &relay.thumbprint(),
            &other
        ),
        Err(tunnel::RefusedReason::ProofInvalid)
    );
}

#[test]
fn a_signed_call_node_made_verifies() {
    let doc = node();
    let home = doc.home.pair();
    let call = &doc.call;
    let request = httpsig::Request {
        method: "POST",
        target_uri: &call.target_uri,
        content_type: Some(httpsig::CONTENT_TYPE),
        body: call.body.as_bytes(),
    };
    let presented = httpsig::parse(&call.signature_input, &call.signature).unwrap();
    assert_eq!(presented.keyid, home.thumbprint());
    let now = presented.created + 10;
    httpsig::verify(&presented, &home, &request, Some(&call.content_digest), now).unwrap();
    let changed = httpsig::Request {
        method: "PUT",
        ..request
    };
    assert_eq!(
        httpsig::verify(&presented, &home, &changed, Some(&call.content_digest), now),
        Err(httpsig::SigError::Signature)
    );
    // The body Node wrote is the crate's body of the call.
    let body: homesm_remote_link_proto::api::LinkCodeRequest = serde_json::from_str(&call.body).unwrap();
    assert_eq!(body.public_key, home);
}

#[test]
fn a_token_and_a_list_node_made_verify() {
    let doc = node();
    let accepted = keylist::verify(
        &doc.list,
        &doc.roots,
        "https://api.brand.example",
        Some(1_794_009_600),
        None,
    )
    .unwrap();
    let keys = accepted.payload.keys;
    let verified = licence::verify(&doc.token, &keys, "https://api.brand.example", 1_794_009_660).unwrap();
    assert_eq!(verified.claims.hub_key, doc.home.pair().thumbprint());
    let mut forged = doc.token.clone();
    forged.payload = forged.payload.replace('A', "B");
    assert!(licence::verify(&forged, &keys, "https://api.brand.example", 1_794_009_660).is_err());
    let mut list = doc.list.clone();
    list.payload = URL_SAFE_NO_PAD.encode(b"{}");
    assert_eq!(
        keylist::verify(
            &list,
            &doc.roots,
            "https://api.brand.example",
            Some(1_794_009_600),
            None
        ),
        Err(keylist::ListError::Signature)
    );
}

/// Writes `crate-signed.json` for `node node-cross-check.mjs verify`. Runs
/// only when asked.
#[test]
fn write_what_the_crate_signs_for_node() {
    if std::env::var("HOMESM_WRITE_CRATE_SIGNED").as_deref() != Ok("1") {
        return;
    }
    let b64 = |b: &[u8]| URL_SAFE_NO_PAD.encode(b);
    let pair = SigningPair::generate().unwrap();
    let home = pair.thumbprint();
    let statement = tunnel::proof_statement(Role::Home, &home, &home, &[7; 32]);
    let request = httpsig::Request {
        method: "GET",
        target_uri: "https://api.brand.example/v1/services",
        content_type: None,
        body: b"",
    };
    let signed = httpsig::sign(&pair, &request, 1_794_009_600, &httpsig::nonce(&[9; 16])).unwrap();
    let params = signed
        .signature_input
        .strip_prefix("sig1=")
        .and_then(|r| r.split_once(", sig2="))
        .unwrap()
        .0;
    let base = httpsig::signature_base(
        &[("@method", request.method), ("@target-uri", request.target_uri)],
        params,
    );
    let ec87 = SigningKey::generate(Alg::Es384).unwrap();
    let ml87 = SigningKey::generate(Alg::MlDsa87).unwrap();
    let statement_list = keylist::statement(b"{\"kind\":\"service-keys\"}");
    let mut checks = vec![
        json!({ "what": "a tunnel proof", "type": "ml-dsa-65", "public_key": b64(pair.public().ml().as_bytes()),
            "message": b64(&statement), "signature": b64(&pair.ml().sign(&statement).unwrap()) }),
        json!({ "what": "a signature base, sig1", "type": "ec", "public_key": b64(pair.public().ec().as_bytes()),
            "message": b64(base.as_bytes()), "signature": b64(&pair.ec().sign(base.as_bytes()).unwrap()) }),
        json!({ "what": "a signature base, sig2", "type": "ml-dsa-65", "public_key": b64(pair.public().ml().as_bytes()),
            "message": b64(base.as_bytes()), "signature": b64(&pair.ml().sign(base.as_bytes()).unwrap()) }),
    ];
    for (key, kind) in [(&ec87, "ec"), (&ml87, "ml-dsa-87")] {
        checks.push(
            json!({ "what": "a list's statement", "type": kind, "public_key": key.public().to_base64url(),
            "message": b64(&statement_list), "signature": b64(&key.sign(&statement_list).unwrap()) }),
        );
    }
    let doc: Value = json!({
        "about": "TEST ONLY: keys and signatures the crate made for node-cross-check.mjs verify; nobody may trust these keys.",
        "pair": { "ec": pair.public().ec().to_base64url(), "ml": pair.public().ml().to_base64url(), "thumbprint": home.as_str() },
        "checks": checks,
    });
    std::fs::write(
        fixtures().join("crate-signed.json"),
        serde_json::to_string_pretty(&doc).unwrap() + "\n",
    )
    .unwrap();
}
