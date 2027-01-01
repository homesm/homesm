//! Accounts and what each may do (`docs/modules/mqttsm.md#accounts-and-permissions`).
//!
//! A password is checked one of two ways: the SHA-256 of a random password
//! HomeSM made (`sha256$<hex>`), which costs nothing, or Argon2id
//! (`argon2id$m=…,t=…,p=…$<salt hex>$<hash hex>`, HomeSM's own format) for a
//! password a person chose. Argon2 checks run off the broker's thread, one at
//! a time, so a crowd of clients reconnecting together needs the memory of one
//! check; once an account's password has passed, its SHA-256 is kept in memory
//! and the next login with it costs nothing. The last one that did not pass is
//! kept too: a device set up with a wrong password tries it again every few
//! seconds.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use argon2::{Algorithm, Argon2, Params, Version};
use homesm_mqtt::topic;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use tokio::time::Instant;

/// An account as it is set up: in the standalone file, or by HomeSM.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct AccountConfig {
    pub name: String,
    /// `sha256$<64 hex>` or `argon2id$m=…,t=…,p=…$<salt hex>$<hash hex>`.
    pub password: String,
    #[serde(default)]
    pub publish: Vec<String>,
    #[serde(default)]
    pub subscribe: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_packet: Option<u32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

enum Secret {
    Sha256([u8; 32]),
    Argon2 {
        m: u32,
        t: u32,
        p: u32,
        salt: Vec<u8>,
        hash: Vec<u8>,
    },
}

pub(crate) struct Account {
    pub name: Box<str>,
    secret: Secret,
    publish: Vec<Box<str>>,
    subscribe: Vec<Box<str>>,
    max_packet: Option<u32>,
    /// The SHA-256 of a person's password once it passed Argon2.
    passed: RefCell<Option<[u8; 32]>>,
    /// The SHA-256 of the last password that did not pass Argon2.
    failed: RefCell<Option<[u8; 32]>>,
    /// When a refused login of it was last logged.
    pub refusal_logged: Cell<Option<Instant>>,
    /// As it was set up, to tell when it changes.
    config: AccountConfig,
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Memory for one Argon2id check of a password chosen here: 4 MiB.
const ARGON_M_KIB: u32 = 4096;
const ARGON_T: u32 = 3;
const ARGON_P: u32 = 1;
/// The most memory a stored hash may ask a check to use: 64 MiB.
const ARGON_M_MAX: u32 = 64 * 1024;

fn argon(m: u32, t: u32, p: u32) -> Option<Argon2<'static>> {
    let params = Params::new(m, t, p, Some(32)).ok()?;
    Some(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

fn parse_secret(s: &str) -> Result<Secret, String> {
    if let Some(h) = s.strip_prefix("sha256$") {
        let raw = unhex(h)
            .filter(|b| b.len() == 32)
            .ok_or("a sha256 password needs 64 hex digits")?;
        let mut out = [0u8; 32];
        out.copy_from_slice(&raw);
        return Ok(Secret::Sha256(out));
    }
    let mut it = s.split('$');
    let (Some("argon2id"), Some(params), Some(salt), Some(hash), None) =
        (it.next(), it.next(), it.next(), it.next(), it.next())
    else {
        return Err("a password is sha256$<hex> or argon2id$m=…,t=…,p=…$<salt>$<hash>".into());
    };
    let (mut m, mut t, mut p) = (ARGON_M_KIB, ARGON_T, ARGON_P);
    for kv in params.split(',') {
        match kv.split_once('=') {
            Some(("m", v)) => m = v.parse().map_err(|_| "argon2 m")?,
            Some(("t", v)) => t = v.parse().map_err(|_| "argon2 t")?,
            Some(("p", v)) => p = v.parse().map_err(|_| "argon2 p")?,
            _ => return Err(format!("unknown argon2 parameter {kv}")),
        }
    }
    if m > ARGON_M_MAX {
        return Err(format!("argon2 m={m} needs more than {ARGON_M_MAX} KiB"));
    }
    argon(m, t, p).ok_or("argon2 parameters")?;
    let (Some(salt), Some(hash)) = (unhex(salt), unhex(hash)) else {
        return Err("argon2 salt and hash are hex".into());
    };
    Ok(Secret::Argon2 { m, t, p, salt, hash })
}

/// The Argon2id hash of `password`, for the standalone file (`homesm mqttsm hash`).
pub fn hash_password(password: &str) -> Result<String, String> {
    let mut salt = [0u8; 16];
    homesm_base::ids::fill(&mut salt)?;
    let a = argon(ARGON_M_KIB, ARGON_T, ARGON_P).ok_or("argon2 parameters")?;
    let mut out = [0u8; 32];
    a.hash_password_into(password.as_bytes(), &salt, &mut out)
        .map_err(|e| e.to_string())?;
    Ok(format!(
        "argon2id$m={ARGON_M_KIB},t={ARGON_T},p={ARGON_P}${}${}",
        hex(&salt),
        hex(&out)
    ))
}

/// `sha256$<hex>` of a random password, as HomeSM stores the ones it makes.
pub fn sha256_secret(password: &[u8]) -> String {
    format!("sha256${}", hex(&Sha256::digest(password)))
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn valid_pattern(p: &str) -> bool {
    // `%u` and `%c` are filled in per client; check the rest as a filter.
    topic::valid_filter(&p.replace("%u", "u").replace("%c", "c"))
}

impl Account {
    pub(crate) fn from_config(c: &AccountConfig) -> Result<Account, String> {
        if c.name.is_empty() {
            return Err("an account needs a name".into());
        }
        let secret = parse_secret(&c.password).map_err(|e| format!("account {}: {e}", c.name))?;
        for p in c.publish.iter().chain(&c.subscribe) {
            if !valid_pattern(p) {
                return Err(format!("account {}: {p} is not a topic filter", c.name));
            }
        }
        Ok(Account {
            name: c.name.as_str().into(),
            secret,
            publish: c.publish.iter().map(|s| s.as_str().into()).collect(),
            subscribe: c.subscribe.iter().map(|s| s.as_str().into()).collect(),
            max_packet: c.max_packet,
            passed: RefCell::new(None),
            failed: RefCell::new(None),
            refusal_logged: Cell::new(None),
            config: c.clone(),
        })
    }

    /// Whether a password with this SHA-256 passed Argon2 or did not, as far
    /// as that is known.
    fn known(&self, digest: &[u8; 32]) -> Option<bool> {
        let is = |kept: &RefCell<Option<[u8; 32]>>| kept.borrow().is_some_and(|d| same(&d, digest));
        if is(&self.passed) {
            Some(true)
        } else {
            is(&self.failed).then_some(false)
        }
    }
}

/// Every account, found by name.
#[derive(Default)]
pub(crate) struct Accounts {
    by_name: HashMap<Box<str>, Rc<Account>>,
}

impl Accounts {
    pub(crate) fn new(list: &[AccountConfig]) -> Result<Accounts, String> {
        let mut by_name = HashMap::new();
        for c in list {
            let a = Account::from_config(c)?;
            if by_name.insert(a.name.clone(), Rc::new(a)).is_some() {
                return Err(format!("account {} appears twice", c.name));
            }
        }
        Ok(Accounts { by_name })
    }

    pub(crate) fn get(&self, name: &str) -> Option<Rc<Account>> {
        self.by_name.get(name).cloned()
    }

    /// True when `name` is set up the same way in both.
    pub(crate) fn same(&self, other: &Accounts, name: &str) -> bool {
        match (self.by_name.get(name), other.by_name.get(name)) {
            (Some(a), Some(b)) => a.config == b.config,
            _ => false,
        }
    }
}

/// One Argon2 check at a time, for the whole broker.
pub(crate) fn argon_gate() -> Semaphore {
    Semaphore::new(1)
}

/// Checks a login. `None` when the account does not exist or the password is
/// wrong: the two are not told apart.
pub(crate) async fn check(
    account: Option<Rc<Account>>,
    password: &[u8],
    gate: &Semaphore,
) -> Option<Rc<Account>> {
    let account = account?;
    let digest: [u8; 32] = Sha256::digest(password).into();
    match &account.secret {
        Secret::Sha256(h) => same(h, &digest).then_some(account),
        Secret::Argon2 { m, t, p, salt, hash } => {
            if let Some(known) = account.known(&digest) {
                return known.then_some(account);
            }
            let (m, t, p, salt, hash, pw) = (*m, *t, *p, salt.clone(), hash.clone(), password.to_vec());
            let _turn = gate.acquire().await.ok()?;
            // Another client may have come with the same password meanwhile.
            if let Some(known) = account.known(&digest) {
                return known.then_some(account);
            }
            let ok = tokio::task::spawn_blocking(move || {
                let Some(a) = argon(m, t, p) else { return false };
                let mut out = vec![0u8; hash.len()];
                a.hash_password_into(&pw, &salt, &mut out).is_ok() && same(&out, &hash)
            })
            .await
            // Not checked after all: nothing is known of this password.
            .ok()?;
            let slot = if ok { &account.passed } else { &account.failed };
            *slot.borrow_mut() = Some(digest);
            ok.then_some(account)
        }
    }
}

/// What one connected client may do: its account's filters with `%u` and `%c`
/// filled in, or everything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Grant {
    all: bool,
    /// A client of the machine's own socket: HomeSM's own modules. Only they
    /// reach the control topic.
    pub local: bool,
    /// The account it came from.
    pub user: Option<Box<str>>,
    publish: Vec<Box<str>>,
    subscribe: Vec<Box<str>>,
    /// The largest packet the client may send.
    pub max_packet: u32,
}

impl Grant {
    /// Every right: a client of the machine's own socket, or any client when
    /// anonymous clients are allowed.
    pub(crate) fn all(max_packet: u32) -> Grant {
        Grant {
            all: true,
            local: false,
            user: None,
            publish: Vec::new(),
            subscribe: Vec::new(),
            max_packet,
        }
    }

    /// An account's filters for one client. A client's id that is not one
    /// plain level (it holds `/`, `+` or `#`, or begins with `$`) would widen
    /// a filter with `%c`: such filters are left out of its grant.
    pub(crate) fn for_account(a: &Account, client_id: &str, packet: u32, packet_max: u32) -> Grant {
        let plain = !client_id.contains(['/', '+', '#']) && !client_id.starts_with('$');
        let fill = |p: &str| -> Option<Box<str>> {
            if p.contains("%c") && !plain {
                return None;
            }
            Some(p.replace("%u", &a.name).replace("%c", client_id).into())
        };
        Grant {
            all: false,
            local: false,
            user: Some(a.name.clone()),
            publish: a.publish.iter().filter_map(|p| fill(p)).collect(),
            subscribe: a.subscribe.iter().filter_map(|p| fill(p)).collect(),
            max_packet: a.max_packet.map_or(packet, |m| m.clamp(packet, packet_max)),
        }
    }

    /// Every right, and the control topic: a client of the machine's own socket.
    pub(crate) fn local(max_packet: u32) -> Grant {
        Grant {
            local: true,
            ..Grant::all(max_packet)
        }
    }

    pub(crate) fn may_publish(&self, topic_name: &str) -> bool {
        self.all || self.publish.iter().any(|f| topic::matches(f, topic_name))
    }

    /// True when every topic `filter` can match may be subscribed to.
    pub(crate) fn may_subscribe(&self, filter: &str) -> bool {
        self.all || self.subscribe.iter().any(|f| topic::covers(f, filter))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(publish: &[&str], subscribe: &[&str]) -> Account {
        Account::from_config(&AccountConfig {
            name: "zigbee2mqtt".into(),
            password: sha256_secret(b"0123456789abcdef0123456789abcdef"),
            publish: publish.iter().map(|s| (*s).into()).collect(),
            subscribe: subscribe.iter().map(|s| (*s).into()).collect(),
            max_packet: Some(8 * 1024 * 1024),
            note: String::new(),
        })
        .unwrap()
    }

    #[test]
    fn a_grant_fills_in_the_user_and_client_and_checks_both_ways() {
        let a = account(
            &["zigbee2mqtt/#", "homeassistant/#", "clients/%c/state"],
            &["zigbee2mqtt/#", "%u/in"],
        );
        let g = Grant::for_account(&a, "z2m-1", 256 * 1024, 16 * 1024 * 1024);
        assert!(g.may_publish("zigbee2mqtt/hall"));
        assert!(g.may_publish("homeassistant/sensor/x/config"));
        assert!(g.may_publish("clients/z2m-1/state"));
        assert!(!g.may_publish("clients/other/state"));
        assert!(!g.may_publish("tasmota/plug/cmnd"));
        assert!(g.may_subscribe("zigbee2mqtt/+/set"));
        assert!(g.may_subscribe("zigbee2mqtt/in"));
        assert!(!g.may_subscribe("#"));
        assert!(!g.may_subscribe("homeassistant/#"));
        assert_eq!(g.max_packet, 8 * 1024 * 1024);
        assert!(Grant::all(10).may_publish("anything"));
    }

    #[test]
    fn a_client_id_that_is_no_plain_level_gets_no_filter_with_it() {
        let a = account(&["clients/%c/state", "%u/out"], &["clients/%c/#"]);
        for id in ["#", "+", "a/b", "$x", "x#"] {
            let g = Grant::for_account(&a, id, 256 * 1024, 16 * 1024 * 1024);
            assert!(!g.may_publish("clients/other/state"), "{id}");
            assert!(!g.may_publish("clients/#/state"), "{id}");
            assert!(!g.may_subscribe("clients/#"), "{id}");
            assert!(!g.may_subscribe("clients/other/#"), "{id}");
            // The account's other filters stay.
            assert!(g.may_publish("zigbee2mqtt/out"), "{id}");
        }
        let g = Grant::for_account(&a, "plain-1", 256 * 1024, 16 * 1024 * 1024);
        assert!(g.may_publish("clients/plain-1/state"));
        assert!(g.may_subscribe("clients/plain-1/#"));
        assert!(!g.may_subscribe("clients/#"));
    }

    #[test]
    fn bad_accounts_are_refused() {
        let base = AccountConfig {
            name: "x".into(),
            password: sha256_secret(b"p"),
            publish: vec![],
            subscribe: vec![],
            max_packet: None,
            note: String::new(),
        };
        assert!(
            Account::from_config(&AccountConfig {
                name: String::new(),
                ..base.clone()
            })
            .is_err()
        );
        assert!(
            Account::from_config(&AccountConfig {
                password: "plain".into(),
                ..base.clone()
            })
            .is_err()
        );
        assert!(
            Account::from_config(&AccountConfig {
                publish: vec!["a/#/b".into()],
                ..base.clone()
            })
            .is_err()
        );
        assert!(
            Account::from_config(&AccountConfig {
                password: "argon2id$m=999999,t=1,p=1$00$00".into(),
                ..base.clone()
            })
            .is_err()
        );
        assert!(Accounts::new(&[base.clone(), base]).is_err());
    }

    #[tokio::test]
    async fn sha256_and_argon2_passwords_are_checked() {
        let gate = argon_gate();
        let sha = Rc::new(account(&[], &[]));
        assert!(
            check(Some(sha.clone()), b"0123456789abcdef0123456789abcdef", &gate)
                .await
                .is_some()
        );
        assert!(check(Some(sha), b"wrong", &gate).await.is_none());
        assert!(check(None, b"anything", &gate).await.is_none());

        let hashed = hash_password("correct horse").unwrap();
        let person = Rc::new(
            Account::from_config(&AccountConfig {
                name: "me".into(),
                password: hashed,
                publish: vec![],
                subscribe: vec![],
                max_packet: None,
                note: String::new(),
            })
            .unwrap(),
        );
        assert!(check(Some(person.clone()), b"wrong", &gate).await.is_none());
        assert!(person.passed.borrow().is_none());
        assert!(
            check(Some(person.clone()), b"correct horse", &gate)
                .await
                .is_some()
        );
        assert!(person.passed.borrow().is_some(), "the next login costs nothing");
        assert!(
            check(Some(person.clone()), b"correct horse", &gate)
                .await
                .is_some()
        );

        // Both answers are known now: neither waits for a turn at Argon2.
        let _busy = gate.acquire().await.unwrap();
        let at_once = std::time::Duration::from_millis(200);
        for (password, passes) in [(&b"correct horse"[..], true), (b"wrong", false)] {
            let r = tokio::time::timeout(at_once, check(Some(person.clone()), password, &gate)).await;
            assert_eq!(r.expect("no Argon2").is_some(), passes);
        }
        let other = tokio::time::timeout(at_once, check(Some(person), b"another", &gate)).await;
        assert!(other.is_err(), "a password not seen before is checked");
    }
}
