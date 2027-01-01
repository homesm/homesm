//! Every checked example of the contract decodes into this crate's types:
//! the tunnel's messages, the licence tokens, the list of the account
//! service's keys and the service root's keys of
//! `contracts/examples/remote-access`, and the account service's bodies of
//! `contracts/remote-link/examples`. The files are read when the tests run.
//! Every signature in them verifies (the tokens, the signed answer, the
//! signed list, the signed requests, the tunnel's proofs), and the examples
//! agree with each other.
//!
//! **The examples' keys** are made from the bytes written below
//! ([`Keys::new`]): anyone can sign with them, so no program may trust them.
//! The proofs of the tunnel are made for the exporter value [`EXPORTER`].
//!
//! The keyed examples are written by this file too, with
//! `HOMESM_WRITE_EXAMPLES=1 cargo test -p homesm-remote-link-proto --test examples -- write_the_examples`.
//! ECDSA and ML-DSA signatures are random, so the files change each time
//! they are written; what they say does not.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use homesm_remote_link_proto::answers::{self, ServicesClaims};
use homesm_remote_link_proto::jws::{self, Header, Jws};
use homesm_remote_link_proto::key::{PublicPair, SigningPair, Thumbprint};
use homesm_remote_link_proto::keylist::{self, Payload, RootKey, RootKeysFile, SignedList, UnsignedList};
use homesm_remote_link_proto::licence::{self, Claims, Feature, State};
use homesm_remote_link_proto::service::{Alg, KeyUse, ListedKey, SigningKey};
use homesm_remote_link_proto::tunnel::{self, Message, Role};
use homesm_remote_link_proto::{api, httpsig, name};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The account service, its issuer and the homes' domain the examples are
/// written for.
const BASE: &str = "https://api.brand.example/v1";
const ISSUER: &str = "https://api.brand.example";
const HOMES_DOMAIN: &str = "mybrand.example";
/// The month the examples' keys are named for.
const MONTH: &str = "2026-11";
/// The exporter value the examples' proofs are made for: the bytes 0 to 31.
const EXPORTER: [u8; tunnel::EXPORTER_LEN] = {
    let mut bytes = [0u8; tunnel::EXPORTER_LEN];
    let mut i = 0;
    while i < bytes.len() {
        bytes[i] = i as u8;
        i += 1;
    }
    bytes
};
/// The service root's keys of the examples.
const ROOT_EC: &str = "root-ec-test-examples";
const ROOT_ML: &str = "root-ml-test-examples";

fn contracts() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts")
}

const TUNNEL: &str = "examples/remote-access";
const REMOTE_LINK: &str = "remote-link/examples";

/// The JSON files of a folder whose name ends in `.<what>.json`, by name.
fn examples(dir: &str, what: Option<&str>) -> Vec<(String, Value)> {
    let dir = contracts().join(dir);
    let mut found: Vec<(String, Value)> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            what.is_none_or(|what| name.ends_with(&format!(".{what}.json")))
        })
        .map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            let text = std::fs::read_to_string(&path).unwrap();
            (
                name.clone(),
                serde_json::from_str(&text).unwrap_or_else(|e| panic!("{name}: {e}")),
            )
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(!found.is_empty(), "no examples in {}", dir.display());
    found
}

fn example(dir: &str, name: &str) -> Value {
    let path = contracts().join(dir).join(name);
    serde_json::from_str(
        &std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())),
    )
    .unwrap()
}

/// Reads a value into `T` and writes it back: nothing lost, nothing added.
fn round_trip<T: Serialize + for<'de> Deserialize<'de>>(name: &str, value: &Value) -> T {
    let typed: T = serde_json::from_value(value.clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(&serde_json::to_value(&typed).unwrap(), value, "{name}");
    typed
}

fn typed<T: for<'de> Deserialize<'de>>(dir: &str, name: &str) -> T {
    round_trip_loose(name, &example(dir, name))
}

fn round_trip_loose<T: for<'de> Deserialize<'de>>(name: &str, value: &Value) -> T {
    serde_json::from_value(value.clone()).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// The keys of the examples, made from bytes written here.
struct Keys {
    hub: SigningPair,
    relay_a: SigningPair,
    relay_b: SigningPair,
    licence_ec: SigningKey,
    licence_ml: SigningKey,
    answers_ec: SigningKey,
    answers_ml: SigningKey,
    root_ec: SigningKey,
    root_ml: SigningKey,
}

impl Keys {
    fn new() -> Keys {
        let pair = |n: u8| {
            let mut scalar = [n; 48];
            scalar[0] = 1;
            SigningPair::from_secrets(&scalar, &[n.wrapping_add(1); 32]).unwrap()
        };
        let key = |alg, n| SigningKey::for_tests(alg, n).unwrap();
        Keys {
            hub: pair(0x11),
            relay_a: pair(0x21),
            relay_b: pair(0x31),
            licence_ec: key(Alg::Es384, 0x41),
            licence_ml: key(Alg::MlDsa87, 0x42),
            answers_ec: key(Alg::Es384, 0x51),
            answers_ml: key(Alg::MlDsa87, 0x52),
            root_ec: key(Alg::Es384, 0x61),
            root_ml: key(Alg::MlDsa87, 0x62),
        }
    }

    fn kid(key_use: KeyUse, alg: Alg) -> String {
        format!("{}-{}-{MONTH}", key_use.kid_prefix(), alg.kid_part())
    }

    /// The account service's keys, as the signed list names them.
    fn listed(&self) -> Vec<ListedKey> {
        vec![
            ListedKey::new(
                &Self::kid(KeyUse::Licence, Alg::Es384),
                KeyUse::Licence,
                &self.licence_ec.public(),
                None,
            ),
            ListedKey::new(
                &Self::kid(KeyUse::Licence, Alg::MlDsa87),
                KeyUse::Licence,
                &self.licence_ml.public(),
                None,
            ),
            ListedKey::new(
                &Self::kid(KeyUse::Answers, Alg::Es384),
                KeyUse::Answers,
                &self.answers_ec.public(),
                None,
            ),
            ListedKey::new(
                &Self::kid(KeyUse::Answers, Alg::MlDsa87),
                KeyUse::Answers,
                &self.answers_ml.public(),
                None,
            ),
        ]
    }

    fn roots(&self) -> RootKeysFile {
        RootKeysFile {
            keys: vec![
                RootKey {
                    kid: ROOT_EC.into(),
                    alg: Alg::Es384.name().into(),
                    public_key: self.root_ec.public().to_base64url(),
                    not_after: None,
                },
                RootKey {
                    kid: ROOT_ML.into(),
                    alg: Alg::MlDsa87.name().into(),
                    public_key: self.root_ml.public().to_base64url(),
                    not_after: None,
                },
            ],
        }
    }

    fn token(&self, claims: &Claims) -> Jws {
        let unsigned = licence::prepare(
            claims,
            &Self::kid(KeyUse::Licence, Alg::Es384),
            &Self::kid(KeyUse::Licence, Alg::MlDsa87),
        )
        .unwrap();
        let ec = self
            .licence_ec
            .sign(unsigned.signing_input(Alg::Es384).as_bytes())
            .unwrap();
        let ml = self
            .licence_ml
            .sign(unsigned.signing_input(Alg::MlDsa87).as_bytes())
            .unwrap();
        unsigned.assemble(&ec, &ml).unwrap()
    }
}

/// A licence example as people read it: the two protected headers and the claims.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LicenceDoc {
    headers: [Header; 2],
    claims: Claims,
}

fn licence_doc(claims: Claims) -> LicenceDoc {
    let header = |alg: Alg| Header {
        alg: alg.name().into(),
        typ: licence::TYPE.into(),
        kid: Keys::kid(KeyUse::Licence, alg),
    };
    LicenceDoc {
        headers: [header(Alg::Es384), header(Alg::MlDsa87)],
        claims,
    }
}

/// A signed request as the examples show one.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SignedRequest {
    about: String,
    key: SignedKey,
    method: String,
    target_uri: String,
    headers: SignedHeaders,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    body: Option<String>,
    base: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SignedKey {
    public_key: PublicPair,
    thumbprint: Thumbprint,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SignedHeaders {
    #[serde(rename = "content-type", default, skip_serializing_if = "Option::is_none")]
    content_type: Option<String>,
    #[serde(rename = "content-digest", default, skip_serializing_if = "Option::is_none")]
    content_digest: Option<String>,
    #[serde(rename = "signature-input")]
    signature_input: String,
    signature: String,
}

/// The signature base of a signed request: what both its signatures sign.
fn base_of(request: &httpsig::Request<'_>, signed: &httpsig::Signed) -> String {
    let params = signed
        .signature_input
        .strip_prefix("sig1=")
        .and_then(|rest| rest.split_once(", sig2="))
        .map(|(params, _)| params)
        .unwrap();
    let mut lines = vec![("@method", request.method), ("@target-uri", request.target_uri)];
    if let (Some(digest), Some(content_type)) = (signed.content_digest.as_deref(), request.content_type) {
        lines.push(("content-digest", digest));
        lines.push(("content-type", content_type));
    }
    httpsig::signature_base(&lines, params)
}

// ------------------------------------------------------------- writing

fn write(dir: &str, name: &str, value: &impl Serialize) {
    let path = contracts().join(dir).join(name);
    let text = serde_json::to_string_pretty(value).unwrap() + "\n";
    std::fs::write(&path, text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

/// Writes every example that holds a key or a signature, from the keys of
/// [`Keys::new`] and what the other examples say. Runs only when asked.
#[test]
fn write_the_examples() {
    if std::env::var("HOMESM_WRITE_EXAMPLES").as_deref() != Ok("1") {
        return;
    }
    let keys = Keys::new();
    let hub = keys.hub.thumbprint();

    // The licences: the claims as they are, for the hub key of the examples.
    let mut active = None;
    for (name, value) in examples(TUNNEL, Some("licence")) {
        let mut claims: Claims = serde_json::from_value(value["claims"].clone()).unwrap();
        claims.hub_key = hub.clone();
        if name == "active.licence.json" {
            active = Some(claims.clone());
        }
        write(TUNNEL, &name, &licence_doc(claims));
    }
    let active = active.expect("active.licence.json");
    let mut renewed = active.clone();
    renewed.iat += 86_400;
    renewed.exp += 86_400;
    renewed.jti = Some("t_01JCD2K8P3QA".into());

    // The tokens.
    let first_token = keys.token(&active);
    let renewed_token = keys.token(&renewed);
    // The linking answer carries the first token and nothing else.
    write(
        REMOTE_LINK,
        "linked.WaitAnswer.json",
        &api::WaitAnswer::Linked(api::Linked { token: first_token }),
    );
    write(
        REMOTE_LINK,
        "renewed.TokenAnswer.json",
        &api::TokenAnswer {
            token: renewed_token.clone(),
        },
    );
    write(
        TUNNEL,
        "token.tunnel.json",
        &Message::Token(tunnel::Token { token: renewed_token }),
    );

    // The services: the home's host, the relays' thumbprints and P-384
    // halves, signed by the answers keys.
    let mut value = example(REMOTE_LINK, "eu1.ServicesClaims.json");
    value["host"] = active.name.host(None, HOMES_DOMAIN).into();
    for (at, relay) in [&keys.relay_a, &keys.relay_b].into_iter().enumerate() {
        value["relays"][at]["key"] = relay.thumbprint().as_str().into();
        value["relays"][at]["ec"] = relay.public().ec().to_base64url().into();
    }
    value["sub"] = active.sub.as_str().into();
    let services: ServicesClaims = serde_json::from_value(value).unwrap();
    write(REMOTE_LINK, "eu1.ServicesClaims.json", &services);
    let unsigned = answers::prepare(
        &services,
        &Keys::kid(KeyUse::Answers, Alg::Es384),
        &Keys::kid(KeyUse::Answers, Alg::MlDsa87),
    )
    .unwrap();
    let ec = keys
        .answers_ec
        .sign(unsigned.signing_input(Alg::Es384).as_bytes())
        .unwrap();
    let ml = keys
        .answers_ml
        .sign(unsigned.signing_input(Alg::MlDsa87).as_bytes())
        .unwrap();
    write(
        REMOTE_LINK,
        "eu1.SignedServices.json",
        &unsigned.assemble(&ec, &ml).unwrap(),
    );

    // The list of keys, signed by the service root of the examples.
    let mut value = example(TUNNEL, "current.service-keys.json");
    value["iss"] = ISSUER.into();
    let mut payload: Payload = serde_json::from_value(value).unwrap();
    payload.keys = keys.listed();
    write(TUNNEL, "current.service-keys.json", &payload);
    write(TUNNEL, "examples.service-root-keys.json", &keys.roots());
    let unsigned = UnsignedList::new(&payload).unwrap();
    let ec = keys.root_ec.sign(unsigned.statement()).unwrap();
    let ml = keys.root_ml.sign(unsigned.statement()).unwrap();
    write(
        REMOTE_LINK,
        "current.KeyList.json",
        &unsigned
            .assemble(&[(ROOT_EC, Alg::Es384, &ec), (ROOT_ML, Alg::MlDsa87, &ml)])
            .unwrap(),
    );

    // The pairs a home and a relay introduce.
    for name in ["first.LinkCodeRequest.json", "again.LinkCodeRequest.json"] {
        let mut request = example(REMOTE_LINK, name);
        request["public_key"] = serde_json::to_value(keys.hub.public()).unwrap();
        write(REMOTE_LINK, name, &request);
    }
    let mut enrol = example(REMOTE_LINK, "relay-a.EnrolRequest.json");
    enrol["public_key"] = serde_json::to_value(keys.relay_a.public()).unwrap();
    write(REMOTE_LINK, "relay-a.EnrolRequest.json", &enrol);

    // The tunnel's hello and proof, for the exporter value of the examples.
    let relay = keys.relay_a.thumbprint();
    let hello = Message::Hello(tunnel::Hello {
        version: tunnel::VERSIONS.to_vec(),
        client: "homesm 0.5.0".into(),
        key: keys.hub.public().clone(),
        proof: tunnel::prove(&keys.hub, Role::Home, &hub, &relay, &EXPORTER).unwrap(),
    });
    write(TUNNEL, "hello.tunnel.json", &hello);
    let proof = Message::Proof(tunnel::Proof {
        key: keys.relay_a.public().clone(),
        proof: tunnel::prove(&keys.relay_a, Role::Relay, &hub, &relay, &EXPORTER).unwrap(),
    });
    write(TUNNEL, "proof.tunnel.json", &proof);

    // Two signed requests: one with a body, one without.
    let body = serde_json::to_string(&example(REMOTE_LINK, "first.LinkCodeRequest.json")).unwrap();
    type Call<'a> = (&'a str, &'a str, &'a str, Option<&'a str>, u8, &'a str);
    let calls: [Call<'_>; 2] = [
        (
            "link-codes.SignedRequest.json",
            "A home asks for a link code: a call with a body, signed with both halves of the examples' hub key.",
            api::path::LINK_CODES,
            Some(&body),
            7,
            "POST",
        ),
        (
            "tokens.SignedRequest.json",
            "A home asks for a fresh licence token: a call without a body, signed with both halves of the examples' hub key.",
            api::path::TOKENS,
            None,
            8,
            "POST",
        ),
    ];
    for (name, about, path, body, nonce, method) in calls {
        let target_uri = format!("{BASE}{path}");
        let request = httpsig::Request {
            method,
            target_uri: &target_uri,
            content_type: body.map(|_| httpsig::CONTENT_TYPE),
            body: body.unwrap_or_default().as_bytes(),
        };
        let nonce = httpsig::nonce(&[nonce; httpsig::NONCE_BYTES]);
        let signed = httpsig::sign(&keys.hub, &request, active.iat, &nonce).unwrap();
        let example = SignedRequest {
            about: about.into(),
            key: SignedKey {
                public_key: keys.hub.public().clone(),
                thumbprint: hub.clone(),
            },
            method: method.into(),
            target_uri: target_uri.clone(),
            headers: SignedHeaders {
                content_type: request.content_type.map(str::to_owned),
                content_digest: signed.content_digest.clone(),
                signature_input: signed.signature_input.clone(),
                signature: signed.signature.clone(),
            },
            body: body.map(str::to_owned),
            base: base_of(&request, &signed),
        };
        write(REMOTE_LINK, name, &example);
    }
}

// ------------------------------------------------------------- checking

/// The list of keys of the examples, checked under the root of the examples.
fn listed_keys() -> Vec<ListedKey> {
    let roots: RootKeysFile = typed(TUNNEL, "examples.service-root-keys.json");
    let list: SignedList = typed(REMOTE_LINK, "current.KeyList.json");
    let payload: Payload = typed(TUNNEL, "current.service-keys.json");
    let accepted = keylist::verify(&list, &roots.keys, ISSUER, Some(payload.issued), None).unwrap();
    assert_eq!(accepted.payload, payload, "the signed list is the plain one");
    accepted.payload.keys
}

#[test]
fn every_tunnel_example_decodes() {
    let (mut kinds, mut reasons, mut notices, mut goaways) =
        (BTreeSet::new(), BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    for (name, value) in examples(TUNNEL, Some("tunnel")) {
        // The file is laid out for people; on the wire the message is one line.
        let mut line = serde_json::to_vec(&value).unwrap();
        line.push(b'\n');
        let message = tunnel::decode(&line).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(value["type"], message.kind(), "{name}");
        let written = tunnel::encode(&message).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&written).unwrap(),
            value,
            "{name}"
        );
        assert_eq!(
            tunnel::take_line(&written).unwrap(),
            Some((message.clone(), written.len())),
            "{name}"
        );
        kinds.insert(message.kind());
        match message {
            Message::Refused(m) => drop(reasons.insert(format!("{:?}", m.reason))),
            Message::Notice(m) => drop(notices.insert(format!("{:?}", m.kind))),
            Message::Goaway(m) => drop(goaways.insert(format!("{:?}", m.reason))),
            Message::Hello(m) => assert_eq!(tunnel::choose_version(&m.version, tunnel::VERSIONS), Some(1)),
            _ => {}
        }
    }
    assert_eq!(
        kinds.into_iter().collect::<Vec<_>>(),
        [
            "goaway", "hello", "notice", "proof", "refused", "stream", "token", "welcome"
        ]
    );
    assert_eq!(
        reasons.len(),
        8,
        "an example of every reason a tunnel is refused for"
    );
    assert_eq!(notices.len(), 4, "an example of every notice");
    assert_eq!(
        goaways.len(),
        2,
        "an example of every reason a relay sends a home away for"
    );
}

#[test]
fn the_proofs_in_the_examples_verify() {
    let hello: Message = typed(TUNNEL, "hello.tunnel.json");
    let proof: Message = typed(TUNNEL, "proof.tunnel.json");
    let (Message::Hello(hello), Message::Proof(proof)) = (hello, proof) else {
        panic!("hello.tunnel.json and proof.tunnel.json");
    };
    let services: ServicesClaims = typed(REMOTE_LINK, "eu1.ServicesClaims.json");
    let active: LicenceDoc = typed(TUNNEL, "active.licence.json");
    let (home, relay) = (hello.key.thumbprint(), proof.key.thumbprint());
    // The home is the licence's, the relay is relay a of the home's list.
    assert_eq!(home, active.claims.hub_key);
    assert_eq!(relay, services.services.relays[0].key);
    // Each verifies for its role, on the connection it was made for. The
    // certificate each end presented is taken to hold its pair's `ec`.
    tunnel::check_proof(
        &hello.key,
        hello.key.ec(),
        &hello.proof,
        Role::Home,
        &home,
        &relay,
        &EXPORTER,
    )
    .unwrap();
    tunnel::check_proof(
        &proof.key,
        proof.key.ec(),
        &proof.proof,
        Role::Relay,
        &home,
        &relay,
        &EXPORTER,
    )
    .unwrap();
    // On another connection, in the other role, or with another certificate, neither does.
    let invalid = Err(tunnel::RefusedReason::ProofInvalid);
    let other = [0xff; tunnel::EXPORTER_LEN];
    assert_eq!(
        tunnel::check_proof(
            &hello.key,
            hello.key.ec(),
            &hello.proof,
            Role::Home,
            &home,
            &relay,
            &other
        ),
        invalid
    );
    assert_eq!(
        tunnel::check_proof(
            &hello.key,
            hello.key.ec(),
            &hello.proof,
            Role::Relay,
            &home,
            &relay,
            &EXPORTER
        ),
        invalid
    );
    assert_eq!(
        tunnel::check_proof(
            &hello.key,
            proof.key.ec(),
            &hello.proof,
            Role::Home,
            &home,
            &relay,
            &EXPORTER
        ),
        invalid
    );
    // The token goes to a relay whose proof verified: the home the token is for proved its pair.
    let token: Message = typed(TUNNEL, "token.tunnel.json");
    let Message::Token(token) = token else {
        panic!("token.tunnel.json");
    };
    let verified = licence::verify_without_clock(&token.token, &listed_keys(), ISSUER).unwrap();
    assert_eq!(verified.claims.admits_tunnel(&hello.key), Ok(()));
}

#[test]
fn every_licence_example_decodes() {
    let mut states = BTreeSet::new();
    for (name, value) in examples(TUNNEL, Some("licence")) {
        let doc: LicenceDoc = round_trip(&name, &value);
        assert_eq!(
            doc,
            licence_doc(doc.claims.clone()),
            "{name}: the headers of the examples' keys"
        );
        // What the examples show is what the account service may issue.
        licence::prepare(&doc.claims, &doc.headers[0].kid, &doc.headers[1].kid)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(doc.claims.iss, ISSUER, "{name}");
        assert!(doc.claims.has(&Feature::RemoteAccess), "{name}");
        states.insert(doc.claims.licence.state.to_string());
        if doc.claims.licence.state == State::Grace {
            assert!(doc.claims.licence.grace_until.is_some(), "{name}");
        }
    }
    assert_eq!(
        states.into_iter().collect::<Vec<_>>(),
        ["active", "grace", "trial"]
    );
}

#[test]
fn the_tokens_in_the_examples_verify() {
    let keys = listed_keys();
    let active: LicenceDoc = typed(TUNNEL, "active.licence.json");
    let hub: api::LinkCodeRequest = typed(REMOTE_LINK, "first.LinkCodeRequest.json");
    let tokens = [
        (TUNNEL, "token.tunnel.json"),
        (REMOTE_LINK, "linked.WaitAnswer.json"),
        (REMOTE_LINK, "renewed.TokenAnswer.json"),
    ];
    for (dir, name) in tokens {
        let token: Jws = serde_json::from_value(example(dir, name)["token"].clone()).unwrap();
        assert!(licence::is_token(&token), "{name}");
        assert!(token.written_len() <= licence::MAX_TOKEN_LEN, "{name}");
        let untimed =
            licence::verify_without_clock(&token, &keys, ISSUER).unwrap_or_else(|e| panic!("{name}: {e}"));
        let iat = untimed.claims.iat;
        let verified =
            licence::verify(&token, &keys, ISSUER, iat + 3600).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(verified.claims.sub, active.claims.sub, "{name}");
        assert_eq!(verified.claims.admits_tunnel(&hub.public_key), Ok(()), "{name}");
        // Refused once its four days are over, from another issuer, and with no key.
        assert_eq!(
            licence::verify(&token, &keys, ISSUER, verified.claims.exp),
            Err(licence::LicenceError::Expired)
        );
        assert_eq!(
            licence::verify(&token, &keys, "https://api.brand.test", iat),
            Err(licence::LicenceError::Issuer)
        );
        assert!(matches!(
            licence::verify(&token, &[], ISSUER, iat),
            Err(licence::LicenceError::UnknownKey(_))
        ));
        // Either half alone is no token.
        for keep in 0..2 {
            let mut one = token.clone();
            one.signatures.remove(1 - keep);
            assert_eq!(
                licence::verify(&one, &keys, ISSUER, iat),
                Err(licence::LicenceError::Malformed),
                "{name}"
            );
        }
        // Its headers are those of the licence examples.
        let read = jws::verify(&token, &keys, licence::TYPE, KeyUse::Licence).unwrap();
        assert_eq!(read.headers, active.headers, "{name}");
    }
    // The first token is the active licence of the examples.
    let linked: Value = example(REMOTE_LINK, "linked.WaitAnswer.json");
    let first: Jws = serde_json::from_value(linked["token"].clone()).unwrap();
    assert_eq!(
        licence::verify_without_clock(&first, &keys, ISSUER)
            .unwrap()
            .claims,
        active.claims
    );
}

#[test]
fn the_signed_answer_and_the_list_verify() {
    let keys = listed_keys();
    let claims: ServicesClaims = typed(REMOTE_LINK, "eu1.ServicesClaims.json");
    let signed: Jws = typed(REMOTE_LINK, "eu1.SignedServices.json");
    let services = answers::verify(&signed, &keys, ISSUER, &claims.sub, Some(claims.iat + 60)).unwrap();
    assert_eq!(services, claims.services);
    // For another installation, signed by licence keys, or after it expired: refused.
    let other = licence::InstallationId::parse("h_4wd9r1n6b3y8f5j2g7s0h4").unwrap();
    assert_eq!(
        answers::verify(&signed, &keys, ISSUER, &other, Some(claims.iat)),
        Err(answers::AnswerError::Installation)
    );
    assert_eq!(
        answers::verify(&signed, &keys, ISSUER, &claims.sub, Some(claims.exp)),
        Err(answers::AnswerError::Expired)
    );
    let licence_only: Vec<ListedKey> = keys
        .iter()
        .filter(|k| k.key_use == KeyUse::Licence)
        .cloned()
        .collect();
    assert!(answers::verify(&signed, &licence_only, ISSUER, &claims.sub, Some(claims.iat)).is_err());
    // The list: refused under another root and when a later one was accepted; its age ends nothing.
    let roots: RootKeysFile = typed(TUNNEL, "examples.service-root-keys.json");
    let list: SignedList = typed(REMOTE_LINK, "current.KeyList.json");
    let payload: Payload = typed(TUNNEL, "current.service-keys.json");
    let now = Some(payload.issued);
    assert_eq!(
        keylist::verify(&list, &[], ISSUER, now, None),
        Err(keylist::ListError::NoRootKey)
    );
    assert_eq!(
        keylist::verify(&list, &roots.keys[..1], ISSUER, now, None),
        Err(keylist::ListError::Signature)
    );
    assert!(matches!(
        keylist::verify(&list, &roots.keys, ISSUER, now, Some(payload.seq + 1)),
        Err(keylist::ListError::Older { .. })
    ));
    let years_later = Some(payload.issued + 3650 * 86_400);
    assert!(keylist::verify(&list, &roots.keys, ISSUER, years_later, Some(payload.seq)).is_ok());
    // Another issuer's list, and a first list on a machine whose clock is
    // not set: refused. A later one there is taken by its number alone.
    assert_eq!(
        keylist::verify(&list, &roots.keys, "https://api.brand.test", now, None),
        Err(keylist::ListError::Issuer)
    );
    assert_eq!(
        keylist::verify(&list, &roots.keys, ISSUER, None, None),
        Err(keylist::ListError::NoClock)
    );
    keylist::verify(&list, &roots.keys, ISSUER, None, Some(payload.seq)).unwrap();
    assert_eq!(payload.iss, ISSUER);
    assert_eq!(keylist::read_unverified(&list).unwrap(), payload);
    assert!(serde_json::to_vec(&list).unwrap().len() <= keylist::MAX_LEN);
    // Every root key of the examples is a test key, and none is in the keys
    // file programs are built with.
    assert!(
        roots
            .keys
            .iter()
            .all(|k| homesm_remote_link_proto::service::is_root_test_kid(&k.kid))
    );
    let built: RootKeysFile = serde_json::from_str(
        &std::fs::read_to_string(contracts().join("keys/service-root-keys.json")).unwrap(),
    )
    .unwrap();
    assert!(
        built.keys.iter().all(|k| {
            !homesm_remote_link_proto::service::is_root_test_kid(&k.kid)
                && roots
                    .keys
                    .iter()
                    .all(|example| example.public_key != k.public_key)
        }),
        "contracts/keys/service-root-keys.json holds the service's own keys alone"
    );
}

#[test]
fn every_remote_link_example_decodes() {
    let mut codes = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for (name, value) in examples(REMOTE_LINK, None) {
        let schema = name.rsplit('.').nth(1).unwrap().to_string();
        match schema.as_str() {
            "LinkCodeRequest" => round_trip::<api::LinkCodeRequest>(&name, &value).check().unwrap(),
            "LinkCode" => round_trip::<api::LinkCode>(&name, &value).check().unwrap(),
            "WaitAnswer" => match round_trip::<api::WaitAnswer>(&name, &value) {
                api::WaitAnswer::Waiting => assert_eq!(value["state"], "waiting"),
                api::WaitAnswer::Linked(linked) => linked.check().unwrap(),
            },
            "TokenAnswer" => round_trip::<api::TokenAnswer>(&name, &value).check().unwrap(),
            "SignedServices" => assert!(round_trip::<Jws>(&name, &value).is_shaped(), "{name}"),
            "ServicesClaims" => round_trip::<ServicesClaims>(&name, &value)
                .services
                .check()
                .unwrap(),
            "KeyList" => drop(round_trip::<SignedList>(&name, &value)),
            "EnrolRequest" => round_trip::<api::EnrolRequest>(&name, &value).check().unwrap(),
            "Enrolled" => round_trip::<api::Enrolled>(&name, &value).check().unwrap(),
            "UsageReport" => round_trip::<api::UsageReport>(&name, &value).check().unwrap(),
            "UsageAnswer" => drop(round_trip::<api::UsageAnswer>(&name, &value)),
            "StripeAnswer" => drop(round_trip::<api::StripeAnswer>(&name, &value)),
            "Health" => assert!(round_trip::<api::Health>(&name, &value).is_ok(), "{name}"),
            "StripeEvent" => {
                // Stripe's own object: the crate reads what the service needs first.
                let event: api::StripeEvent = serde_json::from_value(value.clone()).unwrap();
                assert_eq!(event.id, value["id"]);
                assert_eq!(event.kind, value["type"]);
                assert_eq!(event.data.as_ref(), value.get("data"));
            }
            "Error" => {
                let error = round_trip::<api::Error>(&name, &value);
                assert!(
                    api::ErrorCode::ALL.contains(&error.error.code),
                    "{name}: a code the crate does not know"
                );
                assert_eq!(
                    error.error.now.is_some(),
                    error.error.code == api::ErrorCode::SignatureExpired,
                    "{name}"
                );
                assert_eq!(
                    error.error.state.is_some(),
                    error.error.code == api::ErrorCode::LicenceEnded,
                    "{name}"
                );
                codes.insert(error.error.code.to_string());
            }
            "SignedRequest" => drop(round_trip::<SignedRequest>(&name, &value)),
            other => panic!("{name}: the crate has no type for the schema {other}"),
        }
        seen.insert(schema);
    }
    assert_eq!(
        codes,
        api::ErrorCode::ALL
            .iter()
            .map(|c| c.to_string())
            .collect::<BTreeSet<_>>()
    );
    let all = [
        "EnrolRequest",
        "Enrolled",
        "Error",
        "Health",
        "KeyList",
        "LinkCode",
        "LinkCodeRequest",
        "ServicesClaims",
        "SignedRequest",
        "SignedServices",
        "StripeAnswer",
        "StripeEvent",
        "TokenAnswer",
        "UsageAnswer",
        "UsageReport",
        "WaitAnswer",
    ];
    assert_eq!(seen.into_iter().collect::<Vec<_>>(), all);
}

#[test]
fn the_signed_request_examples_verify() {
    let (mut with_body, mut without_body) = (0, 0);
    let hub = Keys::new().hub;
    for (name, value) in examples(REMOTE_LINK, Some("SignedRequest")) {
        let example: SignedRequest = round_trip(&name, &value);
        assert_eq!(
            example.key.public_key.thumbprint(),
            example.key.thumbprint,
            "{name}"
        );
        assert_eq!(
            example.key.public_key,
            *hub.public(),
            "{name}: the hub key of the examples"
        );
        let body = example.body.as_deref().unwrap_or_default().as_bytes();
        let request = httpsig::Request {
            method: &example.method,
            target_uri: &example.target_uri,
            content_type: example.headers.content_type.as_deref(),
            body,
        };
        let presented = httpsig::parse(&example.headers.signature_input, &example.headers.signature).unwrap();
        assert_eq!(presented.keyid, example.key.thumbprint, "{name}");
        assert_eq!(presented.covers_body, !body.is_empty(), "{name}");
        let digest = example.headers.content_digest.as_deref();
        let now = presented.created + 60;
        httpsig::verify(&presented, &example.key.public_key, &request, digest, now)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            httpsig::verify(
                &presented,
                &example.key.public_key,
                &request,
                digest,
                presented.created + 360
            ),
            Err(httpsig::SigError::Expired)
        );
        let elsewhere = httpsig::Request {
            target_uri: "https://api.brand.test/v1/tokens",
            ..request
        };
        assert_eq!(
            httpsig::verify(&presented, &example.key.public_key, &elsewhere, digest, now),
            Err(httpsig::SigError::Signature)
        );
        // The hub key signs the same header fields again (the signatures
        // themselves are random), and the base the example shows is theirs.
        let again = httpsig::sign(&hub, &request, presented.created, &presented.nonce).unwrap();
        assert_eq!(again.signature_input, example.headers.signature_input, "{name}");
        assert_eq!(again.content_digest, example.headers.content_digest, "{name}");
        assert_eq!(base_of(&request, &again), example.base, "{name}");
        // Either signature alone is refused.
        let (ec, ml) = example.headers.signature.split_once(", ").unwrap();
        for one in [ec, ml] {
            assert_eq!(
                httpsig::parse(&example.headers.signature_input, one),
                Err(httpsig::SigError::Label),
                "{name}"
            );
        }
        assert!(example.headers.signature.len() <= httpsig::MAX_SIGNATURE_LEN);
        if body.is_empty() {
            without_body += 1
        } else {
            with_body += 1
        }
    }
    assert!(
        with_body > 0 && without_body > 0,
        "an example with a body and one without"
    );
}

#[test]
fn the_examples_agree_with_each_other() {
    let keys = Keys::new();
    let active: LicenceDoc = typed(TUNNEL, "active.licence.json");
    let first: api::LinkCodeRequest = typed(REMOTE_LINK, "first.LinkCodeRequest.json");
    let again: api::LinkCodeRequest = typed(REMOTE_LINK, "again.LinkCodeRequest.json");
    let made: api::LinkCode = typed(REMOTE_LINK, "made.LinkCode.json");
    let services: ServicesClaims = typed(REMOTE_LINK, "eu1.ServicesClaims.json");
    let enrol: api::EnrolRequest = typed(REMOTE_LINK, "relay-a.EnrolRequest.json");
    let enrolled: api::Enrolled = typed(REMOTE_LINK, "relay-a.Enrolled.json");
    let api::WaitAnswer::Linked(linked) = typed(REMOTE_LINK, "linked.WaitAnswer.json") else {
        panic!("linked.WaitAnswer.json is not linked");
    };

    // The keys of the examples are the ones written in this file.
    assert_eq!(first.public_key, *keys.hub.public());
    assert_eq!(first.public_key.thumbprint(), active.claims.hub_key);
    assert_eq!(again.public_key, first.public_key);
    assert_eq!(listed_keys(), keys.listed());
    let roots: RootKeysFile = typed(TUNNEL, "examples.service-root-keys.json");
    assert_eq!(roots, keys.roots());

    // The home that asks for a link code is the home of the licence, and
    // the linking answer's token is that licence's.
    assert_eq!(again.installation.as_ref(), Some(&active.claims.sub));
    let first_token = licence::verify_without_clock(&linked.token, &keys.listed(), ISSUER).unwrap();
    assert_eq!(first_token.claims, active.claims);
    // The home's host, in the signed answer, is its name under the homes' domain.
    assert_eq!(
        services.services.host,
        active.claims.name.host(None, HOMES_DOMAIN)
    );
    assert!(api::is_host_of(&services.services.host, &active.claims.name));
    assert_eq!(
        made.link,
        format!("{}/link/{}", services.services.account, made.code)
    );

    // The signed answer is for the licence's installation, and its relays
    // are the ones a linked home is told; relay a enrolled with its pair.
    assert_eq!(services.sub, active.claims.sub);
    assert_eq!(services.iss, ISSUER);
    assert_eq!(enrol.group, services.services.group);
    let relay = services
        .services
        .relays
        .iter()
        .find(|r| r.id == enrolled.id)
        .unwrap();
    assert_eq!(relay.host, enrol.host);
    assert_eq!(Some(relay.port), enrol.port);
    assert_eq!(relay.key, enrol.public_key.thumbprint());
    assert_eq!(relay.ec, *enrol.public_key.ec());
    assert_eq!(enrol.public_key, *keys.relay_a.public());
    assert_eq!(services.services.relays[1].key, keys.relay_b.thumbprint());
    assert_eq!(services.services.relays[1].ec, *keys.relay_b.public().ec());
    let welcome = example(TUNNEL, "welcome.tunnel.json");
    assert_eq!(welcome["relay"], relay.host);

    // A visitor asks for the home by the name its licence gives it.
    for file in ["stream.tunnel.json", "stream-ipv6.tunnel.json"] {
        let sni = example(TUNNEL, file)["sni"].as_str().unwrap().to_string();
        assert_eq!(
            name::parse_host(&sni, HOMES_DOMAIN),
            Some((active.claims.name.clone(), None)),
            "{file}"
        );
    }

    // The signed request for a link code carries the body of the example.
    let signed = example(REMOTE_LINK, "link-codes.SignedRequest.json");
    let body: Value = serde_json::from_str(signed["body"].as_str().unwrap()).unwrap();
    assert_eq!(body, example(REMOTE_LINK, "first.LinkCodeRequest.json"));
    assert_eq!(signed["target_uri"], format!("{BASE}{}", api::path::LINK_CODES));
    let signed = example(REMOTE_LINK, "tokens.SignedRequest.json");
    assert_eq!(signed["target_uri"], format!("{BASE}{}", api::path::TOKENS));

    // The usage report and its answer name the same installations.
    let report: api::UsageReport = typed(REMOTE_LINK, "hourly.UsageReport.json");
    let answer: api::UsageAnswer = typed(REMOTE_LINK, "hourly.UsageAnswer.json");
    let reported: Vec<_> = report.usage.iter().map(|u| &u.installation).collect();
    let answered: Vec<_> = answer.totals.iter().map(|t| &t.installation).collect();
    assert_eq!(reported, answered);
}

/// Every path of the API file has its constant in the crate, and the reverse.
#[test]
fn the_paths_are_the_api_files() {
    let text = std::fs::read_to_string(contracts().join("remote-link/openapi.yaml")).unwrap();
    let in_file: BTreeSet<String> = text
        .lines()
        .skip_while(|line| *line != "paths:")
        .take_while(|line| *line != "components:")
        .filter(|line| line.starts_with("  /"))
        .map(|line| line.trim().trim_end_matches(':').to_string())
        .collect();
    let code = api::Code::parse("WDJB-MJHT").unwrap();
    let in_crate: BTreeSet<String> = [
        api::path::LINK_CODES.to_string(),
        api::path::wait(&code).replace(code.as_str(), "{code}"),
        api::path::TOKENS.to_string(),
        api::path::SERVICES.to_string(),
        api::path::UNLINK.to_string(),
        api::path::KEYS.to_string(),
        api::path::RELAYS_ENROL.to_string(),
        api::path::RELAYS_USAGE.to_string(),
        api::path::STRIPE_EVENTS.to_string(),
        api::path::HEALTH.to_string(),
    ]
    .into();
    assert_eq!(in_file, in_crate);
    assert!(text.contains(&format!("- url: {}", api::DEFAULT_BASE)));
}
