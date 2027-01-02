//! Builds the service root's public keys into the program.
//!
//! The keys are read from the file named by `HOMESM_SERVICE_ROOT_KEYS` (a path, absolute or
//! from the root of the repository `homesm`), or from `contracts/keys/service-root-keys.json`,
//! which holds those of the HomeSM project's own service, and written as a table the crate includes. A file that
//! cannot be read or is not a root keys file stops the build: a program is never built with
//! keys nobody checked. A person who runs an issuer of their own names that service's root
//! keys file here (docs/contracts/remote-access-protocol.md, "The list of keys").
//!
//! A key made for tests (`root-ec-test-<name>`, `root-ml-test-<name>`) is not built into a
//! program of the release profile unless `HOMESM_SERVICE_ROOT_KEYS_TEST=1` says that the
//! program is for a test environment. A file that holds keys but lacks one of the two
//! algorithms stops the build: such a program could accept no list.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::{env, fs};

const DEFAULT: &str = "contracts/keys/service-root-keys.json";
const NAMED: &str = "HOMESM_SERVICE_ROOT_KEYS";
const FOR_TESTS: &str = "HOMESM_SERVICE_ROOT_KEYS_TEST";
const MAX_KEYS: usize = 8;

fn main() -> Result<(), String> {
    println!("cargo:rerun-if-env-changed={NAMED}");
    println!("cargo:rerun-if-env-changed={FOR_TESTS}");
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").map_err(|e| e.to_string())?).join("../..");
    let named = env::var(NAMED).ok().filter(|v| !v.trim().is_empty());
    let file = root.join(named.as_deref().unwrap_or(DEFAULT));
    println!("cargo:rerun-if-changed={}", file.display());
    let text = fs::read_to_string(&file).map_err(|e| {
        format!(
            "the service root keys file {} cannot be read: {e}",
            file.display()
        )
    })?;
    let keys = parse(&text).map_err(|e| format!("the service root keys file {}: {e}", file.display()))?;
    let release = env::var("PROFILE").is_ok_and(|profile| profile == "release");
    let for_tests = env::var(FOR_TESTS).is_ok_and(|value| value == "1");
    if let Some(key) = keys.iter().find(|key| key.test)
        && release
        && !for_tests
    {
        return Err(format!(
            "the service root keys file {} holds {}, a key made for tests: a release build takes it only with \
             {FOR_TESTS}=1, which says that the program is for a test environment and is released to nobody",
            file.display(),
            key.kid
        ));
    }
    let mut table = String::from("&[\n");
    for key in &keys {
        writeln!(
            table,
            "    Entry {{ kid: {:?}, alg: {:?}, public_key: {:?}, not_after: {:?} }},",
            key.kid, key.alg, key.public_key, key.not_after
        )
        .map_err(|e| e.to_string())?;
    }
    table.push_str("]\n");
    let out = PathBuf::from(env::var("OUT_DIR").map_err(|e| e.to_string())?).join("service_root_keys.rs");
    fs::write(&out, table).map_err(|e| format!("{} cannot be written: {e}", out.display()))
}

struct Key {
    kid: String,
    alg: String,
    public_key: String,
    not_after: Option<u64>,
    test: bool,
}

fn parse(text: &str) -> Result<Vec<Key>, String> {
    let value: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
    let object = value.as_object().ok_or("not an object")?;
    if object.keys().any(|k| k != "keys") {
        return Err("a member other than `keys`".into());
    }
    let list = object
        .get("keys")
        .and_then(|k| k.as_array())
        .ok_or("no list `keys`")?;
    if list.len() > MAX_KEYS {
        return Err(format!("more than {MAX_KEYS} keys"));
    }
    let mut keys = Vec::new();
    for entry in list {
        let entry = entry.as_object().ok_or("a key that is not an object")?;
        if entry
            .keys()
            .any(|k| !matches!(k.as_str(), "kid" | "alg" | "public_key" | "not_after"))
        {
            return Err("a key with a member other than kid, alg, public_key and not_after".into());
        }
        let text = |name: &str| {
            entry
                .get(name)
                .and_then(|v| v.as_str())
                .map(str::to_owned)
                .ok_or(format!("a key without {name}"))
        };
        let (kid, alg, public_key) = (text("kid")?, text("alg")?, text("public_key")?);
        let not_after = match entry.get("not_after") {
            None => None,
            Some(v) => Some(v.as_u64().ok_or("not_after is not a whole number")?),
        };
        let (part, len) = match alg.as_str() {
            "ES384" => ("ec", 97),
            "ML-DSA-87" => ("ml", 2592),
            _ => return Err(format!("{kid}: the algorithm {alg} is not ES384 or ML-DSA-87")),
        };
        let rest = kid
            .strip_prefix("root-")
            .and_then(|r| r.strip_prefix(part))
            .and_then(|r| r.strip_prefix('-'))
            .ok_or(format!("{kid} is no key id of the service root for {alg}"))?;
        let year = |y: &str| y.len() == 4 && y.bytes().all(|b| b.is_ascii_digit());
        let test = match rest.strip_prefix("test-") {
            Some(name) => {
                if name.is_empty()
                    || name.len() > 32
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                {
                    return Err(format!("{kid} is no key id of the service root"));
                }
                true
            }
            None => {
                if !year(rest.strip_prefix("reserve-").unwrap_or(rest)) {
                    return Err(format!("{kid} is no key id of the service root"));
                }
                false
            }
        };
        let bytes =
            base64url(&public_key).ok_or(format!("{kid}: the key is not base64url without padding"))?;
        if bytes.len() != len || (alg == "ES384" && bytes.first() != Some(&4)) {
            return Err(format!("{kid}: the key is not an {alg} public key"));
        }
        if keys.iter().any(|k: &Key| k.kid == kid) {
            return Err(format!("{kid} is there twice"));
        }
        keys.push(Key {
            kid,
            alg,
            public_key,
            not_after,
            test,
        });
    }
    if !keys.is_empty()
        && !["ES384", "ML-DSA-87"]
            .iter()
            .all(|alg| keys.iter().any(|k| k.alg == *alg))
    {
        return Err("the file holds keys but not of both algorithms, ES384 and ML-DSA-87".into());
    }
    Ok(keys)
}

/// base64url without padding, decoded.
fn base64url(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        } as u32)
    };
    if text.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    for chunk in text.as_bytes().chunks(4) {
        let mut n = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            n |= value(*c)? << (18 - 6 * i);
        }
        let bytes = n.to_be_bytes();
        out.extend_from_slice(&bytes[1..chunk.len()]);
    }
    Some(out)
}
