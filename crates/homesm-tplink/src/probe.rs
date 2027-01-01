//! Reaching a device: which protocol it speaks, which JSON, and what it is.
//!
//! A device found by a search says how it is reached. One entered by its
//! address is tried in turn: Kasa's legacy protocol (TCP 9999, or the port
//! given), then KLAP's handshake and then the passthrough's over HTTP (port
//! 80, or the port given). Kasa's JSON goes over the legacy protocol and
//! over KLAP in Kasa's form, Tapo's over KLAP in Tapo's form and over the
//! passthrough; where the form does not tell, the other JSON is tried too.

use crate::api::{Family, Profile, Snapshot};
use crate::klap::Form;
use crate::link::{Account, Fail, Link, Way};
use crate::{kasa, tapo};

/// A device reached and read whole.
pub struct Reached {
    pub host: String,
    pub port: u16,
    pub way: Way,
    pub profile: Profile,
    pub snapshot: Snapshot,
}

async fn as_family(link: &mut Link, f: Family) -> Result<(Profile, Snapshot), Fail> {
    match f {
        Family::Kasa => kasa::probe(link).await,
        Family::Tapo => tapo::probe(link).await,
    }
}

/// Reads a device whole in the JSON `family` (when known) or the one its
/// protocol tells.
pub async fn probe(link: &mut Link, family: Option<Family>) -> Result<(Profile, Snapshot), Fail> {
    if let Some(f) = family {
        return as_family(link, f).await;
    }
    match link.way {
        Way::Legacy => kasa::probe(link).await,
        Way::Passthrough => tapo::probe(link).await,
        Way::Klap => {
            link.ready().await?;
            let (first, second) = match link.klap_form() {
                Some(Form::Kasa) => (Family::Kasa, Family::Tapo),
                _ => (Family::Tapo, Family::Kasa),
            };
            match as_family(link, first).await {
                Err(Fail::Unsupported(why)) => as_family(link, second).await.map_err(|e| match e {
                    Fail::Unsupported(_) => Fail::Unsupported(why),
                    e => e,
                }),
                r => r,
            }
        }
    }
}

/// Reaches the device at `host`: with the protocol and port a search
/// found, or each in turn. A device that needs the account, or refuses it,
/// ends the trying.
pub async fn reach(
    host: &str,
    port: Option<u16>,
    way: Option<Way>,
    account: Option<&Account>,
) -> Result<Reached, Fail> {
    let ways = match way {
        Some(w) => vec![w],
        None => vec![Way::Legacy, Way::Klap, Way::Passthrough],
    };
    let mut why: Option<Fail> = None;
    for w in ways {
        let p = port.unwrap_or(w.port());
        let mut link = Link::new(host, p, w, account.cloned());
        match probe(&mut link, None).await {
            Ok((profile, snapshot)) => {
                return Ok(Reached {
                    host: host.to_owned(),
                    port: p,
                    way: w,
                    profile,
                    snapshot,
                });
            }
            Err(e @ (Fail::NeedsAccount | Fail::Refused)) => return Err(e),
            // What says most: a device that answered but not as expected,
            // before one that could not be reached.
            Err(e @ Fail::Unreachable(_)) => {
                if why.is_none() {
                    why = Some(e);
                }
            }
            Err(e) => {
                if !matches!(why, Some(Fail::Protocol(_))) {
                    why = Some(e);
                }
            }
        }
    }
    Err(why.unwrap_or_else(|| Fail::Unreachable("nothing answered".into())))
}
