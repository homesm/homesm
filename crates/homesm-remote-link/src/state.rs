//! What the link keeps on disk, and its state as the Remote Link page shows it.
//!
//! Kept in two documents, both in the core's `secrets.db`:
//! - [`Kept`]: what the home is to its account (the installation's id, its
//!   name and address, its relays), the administrator's switch and the bytes
//!   counted. It is part of a backup.
//! - [`Secret`]: the hub key, the licence token, the certificate with its
//!   key, the accounts at the certificate authorities. It never leaves the
//!   machine: a backup does not hold it.

use homesm_remote_link_proto::api::{Acme, Relay};
use homesm_remote_link_proto::keylist::SignedList;
use homesm_remote_link_proto::licence::{Claims, InstallationId, Token};
use homesm_remote_link_proto::name::{GroupId, HomeName};
use serde::{Deserialize, Serialize};

/// The format of [`Kept`].
pub const FORMAT: u32 = 1;
/// The format of [`Secret`]: 2 holds the hub key as a pair of keys (P-384
/// and ML-DSA-65). A secret of another format is not read: the home is then
/// linked again, as when a backup without its keys was put back.
pub const SECRET_FORMAT: u32 = 2;

/// What the home is to its account. Holds no secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub format: u32,
    /// The installation's id, from the first time the home was linked. Kept
    /// when the home leaves its account, so that linking again offers the
    /// same home at the account pages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installation: Option<InstallationId>,
    /// The home is linked to an account.
    #[serde(default)]
    pub linked: bool,
    /// The administrator's switch.
    #[serde(default = "yes")]
    pub on: bool,
    /// The account service answered that it does not know the home's key.
    #[serde(default)]
    pub removed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<HomeName>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<GroupId>,
    /// The relays of the home's group, as the account service last named them.
    #[serde(default)]
    pub relays: Vec<Relay>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acme: Option<Acme>,
    /// The account pages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The licence has ended: the state the account service named (`ended`,
    /// `none`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<String>,
    /// The bytes the home counted through its tunnels in one calendar month.
    #[serde(default)]
    pub usage: Usage,
}

fn yes() -> bool {
    true
}

impl Default for Kept {
    fn default() -> Self {
        Kept {
            format: FORMAT,
            installation: None,
            linked: false,
            on: true,
            removed: false,
            name: None,
            address: None,
            group: None,
            relays: Vec::new(),
            acme: None,
            account: None,
            ended: None,
            usage: Usage::default(),
        }
    }
}

impl Kept {
    /// The home's host name, from its address.
    pub fn host(&self) -> Option<String> {
        let host = self.address.as_deref()?.strip_prefix("https://")?;
        let host = host.split(['/', ':']).next()?;
        (!host.is_empty()).then(|| host.to_ascii_lowercase())
    }
}

/// Bytes counted in one calendar month (UTC).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// `2026-11`.
    pub month: String,
    pub bytes: u64,
}

/// The calendar month of a time, UTC: `2026-11`.
pub fn month_of(now_s: u64) -> String {
    let (year, month, _) = homesm_base::time::civil_from_days((now_s / 86_400) as i64);
    format!("{year:04}-{month:02}")
}

/// What never leaves the machine.
#[derive(Clone, Serialize, Deserialize)]
pub struct Secret {
    pub format: u32,
    /// The hub key's P-384 half: PKCS#8 in DER, in base64url.
    pub hub_ec: String,
    /// The hub key's ML-DSA-65 half: PKCS#8 in DER (its seed form), in base64url.
    pub hub_ml: String,
    /// The licence token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<Token>,
    /// The signed list of the account service's keys, as it was last
    /// accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<SignedList>,
    /// The highest `seq` of a list of keys the home accepted: a list with a
    /// lower one is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate: Option<StoredCertificate>,
    /// The home's accounts at certificate authorities, at most
    /// [`crate::limits::MAX_ACME_ACCOUNTS`].
    #[serde(default)]
    pub acme_accounts: Vec<AcmeAccount>,
}

impl Secret {
    pub fn new(hub_ec: String, hub_ml: String) -> Secret {
        Secret {
            format: SECRET_FORMAT,
            hub_ec,
            hub_ml,
            token: None,
            keys: None,
            keys_seq: None,
            certificate: None,
            acme_accounts: Vec::new(),
        }
    }
}

/// Never shown: it holds keys.
impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// The home's certificate and its key.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredCertificate {
    /// The name it is for.
    pub host: String,
    /// The certificate and its chain, in PEM, as the authority gave them.
    pub chain: String,
    /// The certificate key: PKCS#8 in base64url, of an ECDSA P-384 key.
    pub key: String,
    /// The directory of the authority that issued it.
    pub directory: String,
}

/// An account of the home at a certificate authority.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcmeAccount {
    /// The authority's ACME directory.
    pub directory: String,
    /// The account's id and key, as the ACME client keeps them.
    pub credentials: serde_json::Value,
}

/// The link's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Off,
    Linking,
    Connecting,
    Certificate,
    Connected,
    Grace,
    Ended,
    NotConnected,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Off => "off",
            Phase::Linking => "linking",
            Phase::Connecting => "connecting",
            Phase::Certificate => "certificate",
            Phase::Connected => "connected",
            Phase::Grace => "grace",
            Phase::Ended => "ended",
            Phase::NotConnected => "not_connected",
        }
    }
}

/// Why the link is off, or not connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Removed,
    /// This build holds no key of the service root: it can check nothing
    /// Remote Link sends, so it cannot use Remote Link.
    NoServiceRoot,
    CodeEnded,
    NoInternet,
    ServiceUnreachable,
    /// The account service answers, with a licence token this home does not
    /// accept.
    TokenNotAccepted,
    RelaysUnreachable,
    Refused,
    Outdated,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Removed => "removed",
            Reason::NoServiceRoot => "no_service_root",
            Reason::CodeEnded => "code_ended",
            Reason::NoInternet => "no_internet",
            Reason::ServiceUnreachable => "service_unreachable",
            Reason::TokenNotAccepted => "token_not_accepted",
            Reason::RelaysUnreachable => "relays_unreachable",
            Reason::Refused => "refused",
            Reason::Outdated => "outdated",
        }
    }
}

/// The tunnel to one relay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TunnelState {
    /// The first connection is being made.
    Connecting,
    Connected,
    /// The relay could not be reached or the tunnel was lost; the home
    /// tries again after a pause.
    Waiting,
    Refused,
    /// The relay said it is going down.
    Leaving,
}

impl TunnelState {
    pub fn as_str(self) -> &'static str {
        match self {
            TunnelState::Connecting => "connecting",
            TunnelState::Connected => "connected",
            TunnelState::Waiting => "waiting",
            TunnelState::Refused => "refused",
            TunnelState::Leaving => "leaving",
        }
    }

    /// Visitors reach the home through this tunnel.
    pub fn carries(self) -> bool {
        matches!(self, TunnelState::Connected | TunnelState::Leaving)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayStatus {
    pub id: String,
    pub host: String,
    pub state: TunnelState,
    /// With `Connected`: since when, seconds since 1970.
    pub since: Option<u64>,
    /// With `Refused`: the relay's reason. With `Waiting`: `unreachable`,
    /// `lost` or `other_key`.
    pub reason: Option<String>,
}

/// A link code, as the person needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkOffer {
    pub code: String,
    pub url: String,
    /// When the code ends, seconds since 1970.
    pub ends: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CertificateStatus {
    pub expires: Option<u64>,
    /// When the next one is ordered.
    pub renews: Option<u64>,
    /// Why the last order failed.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenceStatus {
    /// `trial`, `active`, `grace` from the token; `ended` once the account
    /// service issues none.
    pub state: String,
    pub features: Vec<String>,
    pub paid_until: Option<u64>,
    pub grace_until: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataStatus {
    pub month: String,
    pub used_bytes: u64,
    pub limit_bytes: Option<u64>,
}

/// The link's state as the Remote Link page shows it. Times are seconds since 1970.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub state: Phase,
    pub linked: bool,
    pub on: bool,
    pub reason: Option<Reason>,
    pub link: Option<LinkOffer>,
    pub name: Option<String>,
    pub address: Option<String>,
    pub account: Option<String>,
    /// The thumbprint of the hub key, a pair of keys.
    pub hub_key: Option<String>,
    pub relays: Vec<RelayStatus>,
    pub certificate: Option<CertificateStatus>,
    pub token_expires: Option<u64>,
    pub service_unreachable_since: Option<u64>,
    pub licence: Option<LicenceStatus>,
    pub data: Option<DataStatus>,
    /// What the people of the home should know. From the relays:
    /// `fair_use_near`, `fair_use_reached`, `client_outdated`. The home's
    /// own: `renewal_failing`, once the licence token could not be renewed
    /// for two days.
    pub notices: Vec<&'static str>,
}

/// What the state is worked out from.
pub struct Seen<'a> {
    pub kept: &'a Kept,
    /// A link code is open.
    pub linking: bool,
    /// The last link code ran out.
    pub code_ended: bool,
    pub relays: &'a [RelayStatus],
    /// The home holds a certificate for its name that has not expired.
    pub certificate: bool,
    /// The claims of the licence token the home holds.
    pub claims: Option<&'a Claims>,
    /// The token the home holds can still open a tunnel.
    pub token_valid: bool,
    /// Whether the account service answered the last call; unknown before
    /// the first.
    pub service_reached: Option<bool>,
    /// The last renewal brought no token the home accepts.
    pub renewal_failed: bool,
    /// The account service's last token was one the home did not accept.
    pub token_refused: bool,
    /// This build holds no key of the service root.
    pub no_service_root: bool,
}

/// The link's state and its reason.
pub fn phase(seen: &Seen<'_>) -> (Phase, Option<Reason>) {
    let kept = seen.kept;
    if seen.no_service_root {
        return (Phase::Off, Some(Reason::NoServiceRoot));
    }
    if !kept.linked {
        if seen.linking {
            return (Phase::Linking, None);
        }
        let reason = if kept.removed {
            Some(Reason::Removed)
        } else if seen.code_ended {
            Some(Reason::CodeEnded)
        } else {
            None
        };
        return (Phase::Off, reason);
    }
    if !kept.on {
        return (Phase::Off, None);
    }
    if kept.ended.is_some() {
        return (Phase::Ended, None);
    }
    if seen.relays.iter().any(|r| r.state.carries()) {
        if !seen.certificate {
            return (Phase::Certificate, None);
        }
        let grace = seen
            .claims
            .is_some_and(|c| c.licence.state == homesm_remote_link_proto::licence::State::Grace);
        return (if grace { Phase::Grace } else { Phase::Connected }, None);
    }
    if !seen.token_valid {
        // No relay opens a tunnel without a token that is valid: there is
        // none to wait for until a renewal brings one.
        if seen.token_refused {
            return (Phase::NotConnected, Some(Reason::TokenNotAccepted));
        }
        if seen.renewal_failed || seen.service_reached == Some(false) {
            return (Phase::NotConnected, Some(Reason::ServiceUnreachable));
        }
        // The first renewal has not been answered yet.
        return (Phase::Connecting, None);
    }
    if !seen.relays.is_empty() && seen.relays.iter().all(|r| r.state == TunnelState::Connecting) {
        return (Phase::Connecting, None);
    }
    let refused: Vec<&RelayStatus> = seen
        .relays
        .iter()
        .filter(|r| r.state == TunnelState::Refused)
        .collect();
    if !refused.is_empty() {
        let outdated = refused.iter().all(|r| r.reason.as_deref() == Some("version"));
        return (
            Phase::NotConnected,
            Some(if outdated {
                Reason::Outdated
            } else {
                Reason::Refused
            }),
        );
    }
    if seen.service_reached == Some(false) {
        (Phase::NotConnected, Some(Reason::NoInternet))
    } else {
        (Phase::NotConnected, Some(Reason::RelaysUnreachable))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relay(state: TunnelState, reason: Option<&str>) -> RelayStatus {
        RelayStatus {
            id: "a.eu1".into(),
            host: "a.eu1.relay.brand.example".into(),
            state,
            since: None,
            reason: reason.map(str::to_owned),
        }
    }

    fn seen<'a>(kept: &'a Kept, relays: &'a [RelayStatus]) -> Seen<'a> {
        Seen {
            kept,
            linking: false,
            code_ended: false,
            relays,
            certificate: false,
            claims: None,
            token_valid: true,
            service_reached: Some(true),
            renewal_failed: false,
            token_refused: false,
            no_service_root: false,
        }
    }

    /// A build without a key of the service root says so, linked or not.
    #[test]
    fn a_build_without_a_service_root_cannot_use_remote_link() {
        for linked in [false, true] {
            let kept = Kept {
                linked,
                ..Kept::default()
            };
            let mut s = seen(&kept, &[]);
            s.no_service_root = true;
            assert_eq!(phase(&s), (Phase::Off, Some(Reason::NoServiceRoot)));
        }
        assert_eq!(Reason::NoServiceRoot.as_str(), "no_service_root");
    }

    #[test]
    fn a_home_that_is_not_linked() {
        let mut kept = Kept::default();
        assert_eq!(phase(&seen(&kept, &[])), (Phase::Off, None));
        let mut s = seen(&kept, &[]);
        s.linking = true;
        assert_eq!(phase(&s), (Phase::Linking, None));
        let mut s = seen(&kept, &[]);
        s.code_ended = true;
        assert_eq!(phase(&s), (Phase::Off, Some(Reason::CodeEnded)));
        kept.removed = true;
        assert_eq!(phase(&seen(&kept, &[])), (Phase::Off, Some(Reason::Removed)));
    }

    #[test]
    fn a_linked_home() {
        let mut kept = Kept {
            linked: true,
            ..Kept::default()
        };
        let first = [
            relay(TunnelState::Connecting, None),
            relay(TunnelState::Connecting, None),
        ];
        assert_eq!(phase(&seen(&kept, &first)), (Phase::Connecting, None));
        let one = [
            relay(TunnelState::Connected, None),
            relay(TunnelState::Waiting, Some("unreachable")),
        ];
        assert_eq!(phase(&seen(&kept, &one)), (Phase::Certificate, None));
        let mut s = seen(&kept, &one);
        s.certificate = true;
        assert_eq!(phase(&s), (Phase::Connected, None));
        // A relay that is going down still carries visitors.
        let leaving = [relay(TunnelState::Leaving, None)];
        let mut s = seen(&kept, &leaving);
        s.certificate = true;
        assert_eq!(phase(&s), (Phase::Connected, None));

        let lost = [
            relay(TunnelState::Waiting, Some("unreachable")),
            relay(TunnelState::Waiting, Some("lost")),
        ];
        assert_eq!(
            phase(&seen(&kept, &lost)),
            (Phase::NotConnected, Some(Reason::RelaysUnreachable))
        );
        let mut s = seen(&kept, &lost);
        s.service_reached = Some(false);
        assert_eq!(phase(&s), (Phase::NotConnected, Some(Reason::NoInternet)));
        s.token_valid = false;
        assert_eq!(phase(&s), (Phase::NotConnected, Some(Reason::ServiceUnreachable)));
        // With a token that is valid, a renewal that failed changes nothing yet.
        let mut s = seen(&kept, &one);
        s.certificate = true;
        s.renewal_failed = true;
        s.token_refused = true;
        assert_eq!(phase(&s), (Phase::Connected, None));

        let refused = [
            relay(TunnelState::Refused, Some("overloaded")),
            relay(TunnelState::Waiting, Some("unreachable")),
        ];
        assert_eq!(
            phase(&seen(&kept, &refused)),
            (Phase::NotConnected, Some(Reason::Refused))
        );
        let old = [relay(TunnelState::Refused, Some("version"))];
        assert_eq!(
            phase(&seen(&kept, &old)),
            (Phase::NotConnected, Some(Reason::Outdated))
        );

        kept.ended = Some("ended".into());
        assert_eq!(phase(&seen(&kept, &one)), (Phase::Ended, None));
        kept.on = false;
        assert_eq!(phase(&seen(&kept, &one)), (Phase::Off, None));
    }

    /// Without a token that is valid no tunnel is started, so there is no
    /// relay to tell of: the state says why, and never `connecting` for ever.
    #[test]
    fn a_linked_home_without_a_token_that_is_valid() {
        let kept = Kept {
            linked: true,
            ..Kept::default()
        };
        let none = |change: fn(&mut Seen<'_>)| {
            let mut s = seen(&kept, &[]);
            s.token_valid = false;
            s.service_reached = None;
            change(&mut s);
            phase(&s)
        };
        // Before the first renewal is answered.
        assert_eq!(none(|_| {}), (Phase::Connecting, None));
        assert_eq!(
            none(|s| s.service_reached = Some(true)),
            (Phase::Connecting, None)
        );
        // The account service cannot be reached.
        assert_eq!(
            none(|s| s.service_reached = Some(false)),
            (Phase::NotConnected, Some(Reason::ServiceUnreachable))
        );
        // It answers, with an error (5xx, 429): no token either.
        assert_eq!(
            none(|s| {
                s.service_reached = Some(true);
                s.renewal_failed = true;
            }),
            (Phase::NotConnected, Some(Reason::ServiceUnreachable))
        );
        // It answers with a token the home does not accept.
        assert_eq!(
            none(|s| {
                s.service_reached = Some(true);
                s.renewal_failed = true;
                s.token_refused = true;
            }),
            (Phase::NotConnected, Some(Reason::TokenNotAccepted))
        );
        // A token that is valid and no relay known: not `connecting`.
        assert_eq!(
            phase(&seen(&kept, &[])),
            (Phase::NotConnected, Some(Reason::RelaysUnreachable))
        );
        // Tunnels that were open when the token ran out say their own state
        // only once the home holds a token again.
        let lost = [relay(TunnelState::Waiting, Some("lost"))];
        let mut s = seen(&kept, &lost);
        s.token_valid = false;
        s.renewal_failed = true;
        assert_eq!(phase(&s), (Phase::NotConnected, Some(Reason::ServiceUnreachable)));
    }

    #[test]
    fn what_is_kept_reads_older_and_newer_documents() {
        // A document with less than this program writes, and with more.
        let kept: Kept = serde_json::from_str(r#"{"format":1,"later":true}"#).unwrap();
        assert_eq!(kept, Kept::default());
        let kept = Kept {
            linked: true,
            address: Some("https://K7f2q9.mybrand.example".into()),
            ..Kept::default()
        };
        assert_eq!(kept.host().as_deref(), Some("k7f2q9.mybrand.example"));
        let again: Kept = serde_json::from_str(&serde_json::to_string(&kept).unwrap()).unwrap();
        assert_eq!(again, kept);
        assert_eq!(Kept::default().host(), None);
    }

    #[test]
    fn months() {
        assert_eq!(month_of(0), "1970-01");
        assert_eq!(month_of(1_794_528_000), "2026-11");
        assert_eq!(month_of(1_796_083_199), "2026-11");
        assert_eq!(month_of(1_796_083_200), "2026-12");
    }
}
