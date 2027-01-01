//! What the module keeps in its data folder:
//!
//! - `services.json`: the services added, with what each needs and nothing
//!   more: a forecast's place (rounded to about 100 m) and time zone, the
//!   panels' tilt, direction and power, the grid's zone and the person's
//!   API key, a price zone with the person's surcharge and VAT, the
//!   currency of their bill and a rate they typed, a web
//!   value's address and its secret header, the calendars of before (a
//!   shared link, a Google calendar's sign-in) kept only to be handed over
//!   to `calsync`,
//!   an AI model's API key, its model, standing instructions and daily limit.
//!   a voice's ElevenLabs key and the voice it speaks in.
//!   Readable only by the module's user, as it holds keys and links that
//!   are secrets.
//! - `cache.json`: the last answer of each service, so that a restart asks
//!   no service again before its answer has expired. It is written when an
//!   answer's body changed, and otherwise only when an answer's stamp in the
//!   file is older than half the answer's lifetime, at most once an hour
//!   ([`cache_write`]): an answer that comes again unchanged writes nothing.
//!   It also keeps the European Central Bank's last days of rates.
//!
//! Both are written whole and renamed into place.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{ai, carbon, met, prices, rates, renewable, solar, voice, web};

pub const FILE: &str = "services.json";
pub const CACHE: &str = "cache.json";

/// An API key, a secret link or a secret header: kept, sent to its
/// service, never shown or logged.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Key(pub String);

/// The weather from OpenWeatherMap: the person's key, and whether it has
/// One Call 3.0 (else the free 5-day forecast).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Owm {
    pub key: Key,
    pub one_call: bool,
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(…)")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "service", rename_all = "snake_case")]
pub enum What {
    Weather {
        latitude: f64,
        longitude: f64,
        time_zone: String,
        /// From OpenWeatherMap with the person's key; from MET Norway when
        /// left out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owm: Option<Owm>,
    },
    Solar {
        latitude: f64,
        longitude: f64,
        /// Degrees from flat.
        tilt: u32,
        /// The compass direction the panels face, 180 south.
        direction: u32,
        /// Peak power in kWp.
        kwp: f64,
    },
    Carbon {
        zone: String,
        key: Key,
    },
    /// Electricity prices from Energy-Charts for a bidding zone.
    Prices {
        zone: String,
        /// The person's own surcharge per kWh (network fees, taxes), in the
        /// bill's currency.
        surcharge: f64,
        /// VAT in percent.
        vat: f64,
        /// The currency of the person's bill (ISO 4217); left out for euros.
        #[serde(default = "euro", skip_serializing_if = "is_euro")]
        currency: String,
        /// For a bill in another currency: the rate the person typed (what
        /// 1 EUR is in it); left out for the European Central Bank's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rate: Option<f64>,
    },
    /// A calendar from its shared link (iCalendar), kept only to be handed
    /// over to `calsync`.
    Calendar {
        /// The link, a secret: whoever has it reads the calendar.
        url: Key,
        /// The zone of times without one, and of the calendar's days.
        time_zone: String,
        /// Minutes between readings.
        every: u32,
        /// Minutes before an event that `soon` happens; 0 for never.
        soon: u32,
    },
    /// A Google calendar, kept only to be handed over to `calsync`.
    GoogleCalendar {
        /// The calendar's id at Google.
        calendar: String,
        /// The sign-in's refresh token, a secret; the access token is kept
        /// in memory only.
        refresh: Key,
        /// Whether the sign-in allows adding and removing events.
        write: bool,
        /// The zone of the calendar's days.
        time_zone: String,
        /// Minutes between readings.
        every: u32,
        /// Minutes before an event that `soon` happens; 0 for never.
        soon: u32,
    },
    /// A value read from an address of the person's own.
    WebValue {
        /// The address, kept as a secret (it may carry a key).
        url: Key,
        /// Minutes between readings.
        every: u32,
        /// A JSON pointer to the field, or empty for the whole answer.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        pointer: String,
        /// `Name: value`, sent with each request; a secret.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        header: Option<Key>,
    },
    /// An AI model with the person's own API key: Claude, Anthropic's, or
    /// Gemini, Google's. A model kept before makers were named is Claude.
    Ai {
        #[serde(default, skip_serializing_if = "crate::ai::Maker::is_anthropic")]
        maker: crate::ai::Maker,
        /// The API key, a secret.
        key: Key,
        /// The model's id, such as `claude-haiku-5-5`.
        model: String,
        /// The person's standing instructions, told before every question.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        instructions: String,
        /// Questions a day at most.
        daily_limit: u32,
    },
    /// A voice from ElevenLabs, with the person's own API key.
    Voice {
        /// The API key, a secret.
        key: Key,
        /// The id of the voice it speaks in unless a command names another.
        voice: String,
        /// That voice's name when it was chosen.
        name: String,
    },
}

fn euro() -> String {
    prices::EURO.to_owned()
}

fn is_euro(c: &String) -> bool {
    c == prices::EURO
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Service {
    pub id: String,
    #[serde(flatten)]
    pub what: What,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Store {
    pub format: u32,
    pub services: Vec<Service>,
}

/// The last answer of a service.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Cached {
    /// When it was taken, in milliseconds since 1970.
    pub fetched: i64,
    /// Not to be asked again before this (MET Norway's `Expires`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fresh_until: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weather: Vec<met::Point>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solar: Option<solar::Forecast>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carbon: Option<carbon::Latest>,
    /// The grid's fossil-free and renewable shares from Electricity Maps'
    /// power breakdown, beside the carbon intensity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mix: Option<carbon::Mix>,
    /// Prices in EUR/MWh as the market gave them, by the hour with each
    /// hour's quarters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prices: Vec<prices::Hour>,
    /// Energy-Charts' renewable share of the price zone's country's load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renewable: Option<renewable::Series>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web: Option<web::Got>,
    /// An AI model's usage today and its last answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<ai::Usage>,
    /// A voice service's account's voices, once read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voices: Option<Vec<voice::Voice>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Cache {
    pub format: u32,
    pub services: BTreeMap<String, Cached>,
    /// The European Central Bank's last days of rates, oldest first, for
    /// prices in another currency.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rates: Vec<rates::Day>,
}

impl Cached {
    /// Whether two answers say the same, whatever their stamps: `fetched`,
    /// and `fresh_until`, which a service moves with each answer. Every
    /// field is named, so that a field added later is compared, or left out
    /// here on purpose. The grid's shares (`mix`, `renewable`) are left out:
    /// they come hourly beside their service's own answer and ride with the
    /// file's next write, never causing one.
    pub fn same_answer(&self, other: &Cached) -> bool {
        let Cached {
            fetched: _,
            fresh_until: _,
            last_modified,
            weather,
            solar,
            carbon,
            mix: _,
            prices,
            renewable: _,
            web,
            ai,
            voices,
        } = self;
        *last_modified == other.last_modified
            && *weather == other.weather
            && *solar == other.solar
            && *carbon == other.carbon
            && *prices == other.prices
            && *web == other.web
            && *ai == other.ai
            && *voices == other.voices
    }
}

/// Stamp-only writes of `cache.json` come at most this often.
pub const STAMP_EVERY: i64 = homesm_base::time::HOUR;

/// What `cache.json` needs now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheWrite {
    /// Nothing: every answer in it says what the module holds, and no stamp
    /// in it is old enough to be written again.
    No,
    /// A service was added or removed, or an answer's body changed.
    Body,
    /// Only stamps: one in the file is older than half its answer's
    /// lifetime, and the file was not written for an hour.
    Stamp,
}

/// Whether `cache.json` is to be written: `written` is what the file
/// holds, `live` each service's answer now with how long it lasts (none:
/// only its body counts, as an AI model's usage), `stamped` when the file
/// was last written. A restart reads the file's stamps, so a stamp that is
/// written again once it is half its answer's lifetime old still spares the
/// service a question for the rest of it.
pub fn cache_write<'a>(
    written: &Cache,
    live: impl ExactSizeIterator<Item = (&'a str, &'a Cached, Option<i64>)>,
    stamped: Option<i64>,
    now: i64,
) -> CacheWrite {
    if live.len() != written.services.len() {
        return CacheWrite::Body;
    }
    let mut stamp = false;
    for (id, cached, lifetime) in live {
        let Some(old) = written.services.get(id) else {
            return CacheWrite::Body;
        };
        if !cached.same_answer(old) {
            return CacheWrite::Body;
        }
        if let Some(l) = lifetime
            && cached.fetched > old.fetched
            && now - old.fetched > l / 2
        {
            stamp = true;
        }
    }
    if stamp && stamped.is_none_or(|t| now - t >= STAMP_EVERY) {
        CacheWrite::Stamp
    } else {
        CacheWrite::No
    }
}

pub fn load(dir: &Path) -> Result<Store, String> {
    match std::fs::read(dir.join(FILE)) {
        Ok(bytes) => {
            let s: Store =
                serde_json::from_slice(&bytes).map_err(|e| format!("{FILE} cannot be read: {e}"))?;
            if s.format != 1 {
                return Err(format!(
                    "{FILE} is of format {}, which this version does not know",
                    s.format
                ));
            }
            Ok(s)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Store {
            format: 1,
            services: Vec::new(),
        }),
        Err(e) => Err(format!("{FILE} cannot be read: {e}")),
    }
}

/// The cache, or an empty one: it only saves requests.
pub fn load_cache(dir: &Path) -> Cache {
    std::fs::read(dir.join(CACHE))
        .ok()
        .and_then(|b| serde_json::from_slice::<Cache>(&b).ok())
        .filter(|c| c.format == 1)
        .unwrap_or(Cache {
            format: 1,
            services: BTreeMap::new(),
            rates: Vec::new(),
        })
}

pub fn save(dir: &Path, s: &Store) -> std::io::Result<()> {
    homesm_modkit::files::write_private(
        dir,
        FILE,
        &serde_json::to_vec_pretty(s).map_err(std::io::Error::other)?,
    )
}

pub fn save_cache(dir: &Path, c: &Cache) -> std::io::Result<()> {
    homesm_modkit::files::write_private(dir, CACHE, &serde_json::to_vec(c).map_err(std::io::Error::other)?)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use homesm_base::time::{DAY, MINUTE};

    fn web_answer(fetched: i64, text: &str) -> Cached {
        Cached {
            fetched,
            web: Some(web::Got {
                text: text.into(),
                number: None,
            }),
            ..Cached::default()
        }
    }

    /// A day of a web value read every 15 minutes and a forecast every half
    /// hour, both unchanged: no write for the answers themselves, and their
    /// stamps at most once an hour. A changed answer is written at once.
    #[test]
    fn cache_is_written_for_changes_and_stamps_at_most_hourly() {
        let start = 1_795_392_000_000;
        let quarter = 15 * MINUTE;
        let mut file = Cache {
            format: 1,
            rates: Vec::new(),
            services: BTreeMap::from([
                ("web_a".to_owned(), web_answer(start, "21 °C")),
                (
                    "weather_b".to_owned(),
                    Cached {
                        fetched: start,
                        fresh_until: Some(start + 30 * MINUTE),
                        ..Cached::default()
                    },
                ),
            ]),
        };
        let mut live = file.services.clone();
        let mut stamped = Some(start);
        let (mut bodies, mut stamps) = (0, 0);
        let mut now = start;
        while now < start + DAY {
            now += quarter;
            if let Some(c) = live.get_mut("web_a") {
                c.fetched = now;
            }
            if (now - start) % (30 * MINUTE) == 0
                && let Some(w) = live.get_mut("weather_b")
            {
                w.fetched = now;
                w.fresh_until = Some(now + 30 * MINUTE);
            }
            let it = live.iter().map(|(id, c)| {
                let lifetime = c.fresh_until.map_or(quarter, |u| u - c.fetched);
                (id.as_str(), c, Some(lifetime))
            });
            match cache_write(&file, it, stamped, now) {
                CacheWrite::No => {}
                CacheWrite::Body => bodies += 1,
                CacheWrite::Stamp => {
                    stamps += 1;
                    file.services = live.clone();
                    stamped = Some(now);
                }
            }
        }
        assert_eq!(bodies, 0, "an answer that comes again unchanged writes nothing");
        assert!((1..=24).contains(&stamps), "{stamps} stamp writes in a day");
        // The file's stamps are never much older than an hour.
        assert!(now - file.services["web_a"].fetched <= 75 * MINUTE);

        // A new answer is written at once, stamp or not.
        let mut changed = live.clone();
        changed.insert("web_a".into(), web_answer(now, "22 °C"));
        let it = changed.iter().map(|(id, c)| (id.as_str(), c, Some(quarter)));
        assert_eq!(cache_write(&file, it, Some(now), now), CacheWrite::Body);
        // So is a service added or removed.
        let fewer: Vec<_> = live.iter().take(1).collect();
        let it = fewer.into_iter().map(|(id, c)| (id.as_str(), c, Some(quarter)));
        assert_eq!(cache_write(&file, it, Some(now), now), CacheWrite::Body);
        // An answer without a lifetime (an AI model's usage) counts by its
        // body alone: its stamp is never written by itself.
        let ai = Cache {
            format: 1,
            rates: Vec::new(),
            services: BTreeMap::from([(
                "ai_c".to_owned(),
                Cached {
                    fetched: start,
                    ..Cached::default()
                },
            )]),
        };
        let later = Cached {
            fetched: now,
            ..Cached::default()
        };
        let it = std::iter::once(("ai_c", &later, None));
        assert_eq!(cache_write(&ai, it, None, now), CacheWrite::No);
    }

    /// A `cache.json` written before the quarters (and the grid's shares)
    /// were kept is read: its prices are hours, each quarter the hour's
    /// price, and its other answers as they were.
    #[test]
    fn a_cache_written_before_quarters_is_read() {
        let dir = std::env::temp_dir().join(format!("homesm-online-cache-{}", homesm_base::ids::random(8)));
        std::fs::create_dir_all(&dir).unwrap();
        let t = 1_794_268_800_000_i64;
        std::fs::write(
            dir.join(CACHE),
            format!(
                r#"{{"format":1,"services":{{"prices_c":{{"fetched":{t},"prices":[{{"t":{t},"eur_mwh":296.5}},{{"t":{},"eur_mwh":297.5}}]}},
                   "carbon_b":{{"fetched":{t},"carbon":{{"zone":"BE","intensity":254.0,"at":{t}}}}}}}}}"#,
                t + homesm_base::time::HOUR
            ),
        )
        .unwrap();
        let c = load_cache(&dir);
        let prices = &c.services["prices_c"].prices;
        assert_eq!(
            prices,
            &vec![
                prices::Hour::whole(t, 296.5),
                prices::Hour::whole(t + homesm_base::time::HOUR, 297.5)
            ]
        );
        assert_eq!(prices[0].quarter(2), 296.5);
        assert!(c.services["prices_c"].renewable.is_none());
        let carbon = &c.services["carbon_b"];
        assert_eq!(carbon.carbon.as_ref().map(|l| l.intensity), Some(254.0));
        assert!(carbon.mix.is_none());
        // Written again, the shares and quarters come back as they were.
        let mut again = c.clone();
        let mix = carbon::Mix {
            fossil_free: Some(63.0),
            renewable: None,
            taken: t,
        };
        if let Some(s) = again.services.get_mut("carbon_b") {
            s.mix = Some(mix.clone());
        }
        save_cache(&dir, &again).unwrap();
        let back = load_cache(&dir);
        assert_eq!(back.services["carbon_b"].mix, Some(mix));
        assert!(back.services["carbon_b"].same_answer(&c.services["carbon_b"]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The grid's shares never cause a write of `cache.json`: an hour's new
    /// breakdown or renewable share beside answers that came again
    /// unchanged writes nothing; they go into the file with its next write.
    #[test]
    fn the_shares_alone_write_nothing() {
        let t = 1_795_392_000_000_i64;
        let hour = homesm_base::time::HOUR;
        let series = |taken: i64, share: f64| renewable::Series {
            taken,
            step: 15 * homesm_base::time::MINUTE,
            shares: vec![(taken, share)],
            guess: false,
        };
        let mix = |taken: i64, share: f64| carbon::Mix {
            fossil_free: Some(share),
            renewable: Some(share - 10.0),
            taken,
        };
        let file = Cache {
            format: 1,
            rates: Vec::new(),
            services: BTreeMap::from([
                (
                    "prices_a".to_owned(),
                    Cached {
                        fetched: t,
                        prices: vec![prices::Hour::whole(t, 90.0)],
                        renewable: Some(series(t, 40.0)),
                        ..Cached::default()
                    },
                ),
                (
                    "carbon_b".to_owned(),
                    Cached {
                        fetched: t,
                        mix: Some(mix(t, 60.0)),
                        ..Cached::default()
                    },
                ),
                ("web_c".to_owned(), web_answer(t, "21 °C")),
            ]),
        };
        // An hour on: new shares, the web value again unchanged.
        let mut live = file.services.clone();
        if let Some(c) = live.get_mut("prices_a") {
            c.renewable = Some(series(t + hour, 55.0));
        }
        if let Some(c) = live.get_mut("carbon_b") {
            c.mix = Some(mix(t + hour, 70.0));
        }
        if let Some(c) = live.get_mut("web_c") {
            c.fetched = t + 5 * homesm_base::time::MINUTE;
        }
        let it = live.iter().map(|(id, c)| (id.as_str(), c, Some(2 * hour)));
        assert_eq!(cache_write(&file, it, Some(t), t + hour), CacheWrite::No);
        // A real change writes, and the shares go with it.
        live.insert("web_c".into(), web_answer(t + hour, "22 °C"));
        let it = live.iter().map(|(id, c)| (id.as_str(), c, Some(2 * hour)));
        assert_eq!(cache_write(&file, it, Some(t), t + hour), CacheWrite::Body);
    }

    #[test]
    fn services_round_trip_and_keys_stay_hidden() {
        let dir = std::env::temp_dir().join(format!("homesm-online-store-{}", homesm_base::ids::random(8)));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(load(&dir).unwrap().services.is_empty());
        let s = Store {
            format: 1,
            services: vec![
                Service {
                    id: "weather_a".into(),
                    what: What::Weather {
                        latitude: 51.517,
                        longitude: -0.134,
                        time_zone: "Europe/London".into(),
                        owm: None,
                    },
                },
                Service {
                    id: "carbon_b".into(),
                    what: What::Carbon {
                        zone: "BE".into(),
                        key: Key("k-123".into()),
                    },
                },
                Service {
                    id: "prices_c".into(),
                    what: What::Prices {
                        zone: "BE".into(),
                        surcharge: 0.12,
                        vat: 22.0,
                        currency: "EUR".into(),
                        rate: None,
                    },
                },
                Service {
                    id: "prices_g".into(),
                    what: What::Prices {
                        zone: "CH".into(),
                        surcharge: 0.15,
                        vat: 8.1,
                        currency: "DKK".into(),
                        rate: Some(0.94),
                    },
                },
                Service {
                    id: "calendar_d".into(),
                    what: What::Calendar {
                        url: Key(
                            "https://calendar.google.com/calendar/ical/x/private-k-456/basic.ics".into(),
                        ),
                        time_zone: "Europe/London".into(),
                        every: 15,
                        soon: 30,
                    },
                },
                Service {
                    id: "web_e".into(),
                    what: What::WebValue {
                        url: Key("https://api.example.org/v?key=k-789".into()),
                        every: 60,
                        pointer: "/data/0/price".into(),
                        header: Some(Key("Authorization: Bearer k-000".into())),
                    },
                },
                Service {
                    id: "ai_f".into(),
                    what: What::Ai {
                        maker: crate::ai::Maker::Anthropic,
                        key: Key("sk-ant-k-111".into()),
                        model: "claude-haiku-5-5".into(),
                        instructions: "Answer in German.".into(),
                        daily_limit: 50,
                    },
                },
                Service {
                    id: "voice_f".into(),
                    what: What::Voice {
                        key: Key("sk_k-111".into()),
                        voice: "21m00Tcm4TlvDq8ikWAM".into(),
                        name: "Rachel".into(),
                    },
                },
            ],
        };
        save(&dir, &s).unwrap();
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(text.contains("\"service\": \"weather\""), "{text}");
        assert!(text.contains("\"service\": \"web_value\""), "{text}");
        // Euros are what a price zone kept before currencies is in.
        assert_eq!(text.matches("\"currency\"").count(), 1, "{text}");
        assert_eq!(load(&dir).unwrap().services, s.services);
        let shown = format!("{s:?}");
        assert!(text.contains("\"service\": \"ai\""), "{text}");
        assert!(text.contains("\"service\": \"voice\""), "{text}");
        for secret in ["k-123", "k-456", "k-789", "k-000", "k-111"] {
            assert!(!shown.contains(secret), "{shown}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(FILE)).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "only its own user reads it");
        }
        std::fs::write(dir.join(FILE), b"{broken").unwrap();
        assert!(load(&dir).is_err());
        std::fs::write(dir.join(CACHE), b"{broken").unwrap();
        assert!(load_cache(&dir).services.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
