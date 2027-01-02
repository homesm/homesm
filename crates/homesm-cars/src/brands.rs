//! The makers: what each is called, how a person signs in, its limits and
//! how often its cars are read, and the requests each maker's code makes
//! (`tesla.rs` and the others), reached through one set of functions.

use homesm_modkit::https::{Client, Request, Response};
use homesm_oauth::Secret;
use homesm_oauth::oauth::{App, Started, Tokens};
use homesm_protocol::OpState;
use serde_json::Value as Json;
use tokio::time::Instant;

use crate::car::{Cmd, Status};
use crate::session::{ApiError, Kind, Limit, Session};
use crate::store::Car;
use crate::{bmw, skoda, tesla, volvo};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Brand {
    Tesla,
    Volvo,
    Skoda,
    Bmw,
}

/// How a person signs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignIn {
    /// On the maker's page, pasting back the code it gives (OAuth's
    /// authorization code, with PKCE where the maker takes it).
    Code,
    /// With a key the person made at the maker, and the cars' VINs.
    Keys,
    /// OAuth's device flow: a code the person enters at the maker's page.
    Device,
}

impl Brand {
    /// In the order the set-up conversation offers them.
    pub const ALL: [Brand; 4] = [Brand::Tesla, Brand::Volvo, Brand::Skoda, Brand::Bmw];

    pub fn id(self) -> &'static str {
        match self {
            Brand::Tesla => "tesla",
            Brand::Volvo => "volvo",
            Brand::Skoda => "skoda",
            Brand::Bmw => "bmw",
        }
    }

    pub fn from_id(id: &str) -> Option<Brand> {
        Brand::ALL.into_iter().find(|b| b.id() == id)
    }

    /// The maker, in words: "Tesla said …".
    pub fn maker(self) -> &'static str {
        match self {
            Brand::Tesla => "Tesla",
            Brand::Volvo => "Volvo",
            Brand::Skoda => "Škoda",
            Brand::Bmw => "BMW",
        }
    }

    /// The entry in the list of makers.
    pub fn title(self) -> &'static str {
        match self {
            Brand::Tesla => "Tesla",
            Brand::Volvo => "Volvo",
            Brand::Skoda => "Škoda",
            Brand::Bmw => "BMW and MINI",
        }
    }

    /// What HomeSM does with it, under its entry.
    pub fn about(self) -> &'static str {
        match self {
            Brand::Tesla => {
                "Through Tesla's Fleet API: charge, range, place, locks and climate; lock and unlock, charging \
                 and its limit, climate. A sleeping car is not woken to be read."
            }
            Brand::Volvo => {
                "Through Volvo's Connected Vehicle and Energy APIs: charge, range, charging, place, locks, doors \
                 and windows; lock and unlock, climate on and off."
            }
            Brand::Skoda => {
                "Through Škoda's public MyŠkoda API, with a key made in the MyŠkoda app: charge, range, \
                 charging, place, locks, doors and windows, air conditioning; charging and its limit, air \
                 conditioning on and off."
            }
            Brand::Bmw => {
                "Through BMW's CarData, with your own CarData client from the MyBMW or MINI portal: charge, \
                 range, charging, place, locks, doors and windows, read every 30 minutes at most. CarData only \
                 reads: no commands."
            }
        }
    }

    pub fn sign_in(self) -> SignIn {
        match self {
            Brand::Tesla | Brand::Volvo => SignIn::Code,
            Brand::Skoda => SignIn::Keys,
            Brand::Bmw => SignIn::Device,
        }
    }

    /// The maker's limits, kept by HomeSM itself.
    pub fn limits(self) -> &'static [Limit] {
        match self {
            // Per car and account: 60 data requests, 30 commands and 3
            // wakes a minute. HomeSM reads far less (`poll_ms`).
            Brand::Tesla => &[
                Limit {
                    kind: Some(Kind::Data),
                    window_ms: MINUTE,
                    max: 60,
                },
                Limit {
                    kind: Some(Kind::Command),
                    window_ms: MINUTE,
                    max: 30,
                },
                Limit {
                    kind: Some(Kind::Wake),
                    window_ms: MINUTE,
                    max: 3,
                },
            ],
            // Per Volvo ID and client: 100 requests and 10 commands a
            // minute, and 10,000 calls a day of each API.
            Brand::Volvo => &[
                Limit {
                    kind: None,
                    window_ms: MINUTE,
                    max: 100,
                },
                Limit {
                    kind: Some(Kind::Command),
                    window_ms: MINUTE,
                    max: 10,
                },
                Limit {
                    kind: None,
                    window_ms: 24 * HOUR,
                    max: 10_000,
                },
            ],
            // 20 requests an hour, for a car or a key (Škoda says both):
            // kept for the key.
            Brand::Skoda => &[Limit {
                kind: None,
                window_ms: HOUR,
                max: 20,
            }],
            // 50 requests a day for the account, from midnight UTC.
            Brand::Bmw => &[Limit {
                kind: None,
                window_ms: 0,
                max: 50,
            }],
        }
    }

    /// How often a car is read.
    pub fn poll_ms(self) -> i64 {
        match self {
            // Tesla charges for each request: the car's state every 15
            // minutes, its data only while it is awake.
            Brand::Tesla => 15 * MINUTE,
            // Six requests a read: about 860 a day for a car.
            Brand::Volvo => 10 * MINUTE,
            // One request a read: four of the hour's twenty.
            Brand::Skoda => 15 * MINUTE,
            // At most every 30 minutes; with more cars less often (`poll_for`).
            Brand::Bmw => 30 * MINUTE,
        }
    }

    /// The first read after a command the maker accepted, to see it done.
    pub fn confirm_ms(self) -> i64 {
        match self {
            Brand::Tesla => 3_000,
            Brand::Volvo => 2_000,
            // The car takes its time; two reads within the hour's limit.
            Brand::Skoda => 15_000,
            Brand::Bmw => 0,
        }
    }

    /// Reads to confirm one command, at most.
    pub fn confirm_reads(self) -> usize {
        match self {
            Brand::Tesla => 4,
            Brand::Volvo => 3,
            Brand::Skoda => 2,
            Brand::Bmw => 0,
        }
    }

    /// How often the account's cars are listed again, for cars added or
    /// taken away.
    pub fn list_ms(self) -> i64 {
        match self {
            // A list costs requests of BMW's 50 a day: once a week.
            Brand::Bmw => 7 * 24 * HOUR,
            _ => 24 * HOUR,
        }
    }

    /// How often each of an account's `cars` is read: `poll_ms`, or less
    /// often where the maker's day has room for fewer reads (BMW: 50 a
    /// day, a few kept for lists and renewals).
    pub fn poll_for(self, cars: usize) -> i64 {
        match self {
            Brand::Bmw => self.poll_ms().max(24 * HOUR * cars.max(1) as i64 / 44),
            _ => self.poll_ms(),
        }
    }
}

/// A car the maker listed, before HomeSM keeps it.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub vin: String,
    /// The maker's own id of it, where it has one besides the VIN.
    pub maker_id: String,
    pub maker: String,
    pub model: Option<String>,
    /// The name the person gave it in the maker's app: suggested once.
    pub name: Option<String>,
    pub features: Vec<&'static str>,
    /// What the maker's code keeps of the car.
    pub extra: Json,
}

/// One read of a car.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Read {
    pub status: Status,
    /// `Some(false)` when the maker says the car cannot be reached.
    pub online: Option<bool>,
    /// The car's kept `extra`, when the read changed it.
    pub extra: Option<Json>,
}

/// What became of a command at the maker.
#[derive(Debug, Clone, PartialEq)]
pub enum Sent {
    /// The maker took it: a read shows whether the car did it.
    Accepted(String),
    /// The end, with the evidence.
    Done(OpState, String),
}

/// The HTTP status as the maker means it.
pub fn status_of(brand: Brand, r: &Response) -> u16 {
    match brand {
        Brand::Tesla | Brand::Volvo => r.status,
        Brand::Skoda => skoda::status_of(r),
        Brand::Bmw => bmw::status_of(r),
    }
}

/// How long a 429 without `Retry-After` holds requests off.
pub fn default_hold(brand: Brand, now: i64) -> i64 {
    match brand {
        Brand::Tesla | Brand::Volvo => MINUTE,
        Brand::Skoda => HOUR,
        Brand::Bmw => bmw::hold_until_midnight(now),
    }
}

/// New tokens for the account, as its maker renews them.
pub async fn renew(s: &mut Session, c: &Client) -> Result<Tokens, ApiError> {
    match s.brand {
        Brand::Tesla => tesla::renew(s, c).await,
        Brand::Volvo => volvo::renew(s, c).await,
        Brand::Skoda => Err(ApiError::SignedOut("Škoda did not take the key".into())),
        Brand::Bmw => bmw::renew(s, c).await,
    }
}

/// What a new sign-in needs before its cars are listed.
pub async fn prepare(s: &mut Session, c: &Client) -> Result<(), ApiError> {
    match s.brand {
        Brand::Tesla => tesla::prepare(s, c).await,
        Brand::Volvo | Brand::Skoda => Ok(()),
        Brand::Bmw => bmw::prepare(s, c).await,
    }
}

pub async fn list(s: &mut Session, c: &Client) -> Result<Vec<Found>, ApiError> {
    match s.brand {
        Brand::Tesla => tesla::list(s, c).await,
        Brand::Volvo => volvo::list(s, c).await,
        Brand::Skoda => skoda::list(s, c).await,
        Brand::Bmw => bmw::list(s, c).await,
    }
}

pub async fn read(s: &mut Session, c: &Client, car: &Car) -> Result<Read, ApiError> {
    match s.brand {
        Brand::Tesla => tesla::read(s, c, car).await,
        Brand::Volvo => volvo::read(s, c, car).await,
        Brand::Skoda => skoda::read(s, c, car).await,
        Brand::Bmw => bmw::read(s, c, car).await,
    }
}

pub async fn command(
    s: &mut Session,
    c: &Client,
    car: &Car,
    cmd: Cmd,
    until: Instant,
) -> Result<Sent, ApiError> {
    match s.brand {
        Brand::Tesla => tesla::command(s, c, car, cmd, until).await,
        Brand::Volvo => volvo::command(s, c, car, cmd, until).await,
        Brand::Skoda => skoda::command(s, c, car, cmd, until).await,
        Brand::Bmw => bmw::command(s, c, car, cmd, until).await,
    }
}

/// The OAuth registration of a maker that signs in on its page.
pub fn app(s: &Session) -> App {
    match s.brand {
        Brand::Volvo => volvo::app(s),
        Brand::Bmw => bmw::app(s),
        // Škoda signs in with a key and has none: never asked for one.
        Brand::Tesla | Brand::Skoda => tesla::app(s),
    }
}

/// The maker's sign-in page, with a new state and PKCE challenge.
pub fn start(s: &Session) -> Started {
    app(s).start(&[])
}

/// The request that trades the code from the maker's page for tokens.
pub fn exchange_request(s: &Session, code: &str, verifier: &Secret) -> Request {
    match s.brand {
        Brand::Tesla => tesla::exchange_request(s, code, verifier),
        _ => app(s).exchange_request(code, verifier),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bmws_day_of_50_requests_spreads_the_reads() {
        assert!(Brand::Bmw.poll_for(1) >= 30 * MINUTE, "every 30 minutes at most");
        assert_eq!(
            Brand::Bmw.poll_for(1),
            24 * HOUR / 44,
            "one car: about every 33 minutes"
        );
        assert_eq!(
            Brand::Bmw.poll_for(2),
            24 * HOUR * 2 / 44,
            "two cars: about every 65 minutes"
        );
        assert!(24 * HOUR / Brand::Bmw.poll_for(3) * 3 <= 46);
        assert_eq!(Brand::Tesla.poll_for(5), 15 * MINUTE);
        assert_eq!(Brand::Bmw.list_ms(), 7 * 24 * HOUR);
        for b in Brand::ALL {
            assert_eq!(Brand::from_id(b.id()), Some(b));
            assert!(!b.limits().is_empty(), "{b:?} keeps a limit");
        }
    }
}
