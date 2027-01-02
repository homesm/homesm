//! The services beside the forecasts: electricity prices from Energy-Charts,
//! with the renewable share of the zone's country's load on their `now`,
//! and a value from a web address of the person's own. Their devices, their set-up forms (each tried with one
//! request, whose answer becomes the device's first values), their
//! answers, and `fetch`.

use homesm_base::time::{HOUR, MINUTE, now_ms};
use homesm_base::{Cause, Data, Quality};
use homesm_modkit::Reply;
use homesm_protocol::{
    CommandParams, OpState, Operation, Part, PartCapability, RpcError, SetupStep, Step, code,
};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use crate::store::{Cached, Key, Service, What};
use crate::{
    FlowState, Job, Live, MAX_FRESH, Module, Purpose, REFUSED, STALE_AFTER, http, prices, rates, renewable,
    text, waiting, web,
};

pub const MAX_PRICES: usize = 4;
/// How the euros of the market become another currency, as the form offers it.
const AUTOMATIC: &str = "Automatic (European Central Bank)";
const TYPED: &str = "A rate I type";
/// The highest rate a person may type (what 1 EUR is), and the highest
/// surcharge in a currency other than the euro.
const MAX_RATE: f64 = 100_000.0;
const MAX_SURCHARGE: f64 = 10_000.0;
pub const MAX_WEB_VALUES: usize = 16;
/// What a 429 without `Retry-After` waits.
const ASKED_TO_WAIT: i64 = 10 * MINUTE;
/// A web value's address is read within this, as a person may wait for it.
const FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
const ACCEPT_WEB: &str = "application/json, text/plain;q=0.9, */*;q=0.5";

/// How a request went.
pub(crate) enum Outcome<T> {
    Ok(T),
    /// Tried again after the usual pauses.
    Failed(String),
    /// The service refused or asked to wait: asked again after this long.
    HeldOff(String, i64),
}

fn retry_after(r: &http::Response, now: i64) -> i64 {
    r.retry_after_ms(now)
        .unwrap_or(ASKED_TO_WAIT)
        .clamp(MINUTE, MAX_FRESH)
}

pub(crate) fn prices_outcome(result: Result<http::Response, String>, now: i64) -> Outcome<Vec<prices::Hour>> {
    let r = match result {
        Ok(r) => r,
        Err(e) => return Outcome::Failed(format!("Energy-Charts cannot be reached: {e}")),
    };
    match r.status {
        200 => match prices::parse(&r.body) {
            Ok(h) => Outcome::Ok(h),
            Err(e) => Outcome::Failed(format!("Energy-Charts: {e}")),
        },
        404 => Outcome::HeldOff("Energy-Charts has no prices for this time yet".into(), HOUR),
        429 => Outcome::HeldOff(
            "Energy-Charts asks for fewer requests (429)".into(),
            retry_after(&r, now),
        ),
        400 | 422 => {
            let why = prices::message(&r.body).unwrap_or_else(|| format!("HTTP {}", r.status));
            Outcome::HeldOff(format!("Energy-Charts refused the request: {why}"), REFUSED)
        }
        s => Outcome::Failed(format!("Energy-Charts answered HTTP {s}")),
    }
}

/// Energy-Charts' renewable share, by the prices' rules: a refused country
/// (400, 422) and an answer not licensed CC BY 4.0 are held off six hours
/// and drop the shares kept (`true`), 404 an hour, 429 as asked.
pub(crate) fn share_outcome(
    result: Result<http::Response, String>,
    now: i64,
) -> (Outcome<renewable::Series>, bool) {
    let r = match result {
        Ok(r) => r,
        Err(e) => {
            return (
                Outcome::Failed(format!("Energy-Charts cannot be reached: {e}")),
                false,
            );
        }
    };
    match r.status {
        200 => match renewable::parse(&r.body, now) {
            Ok(s) => (Outcome::Ok(s), false),
            Err(renewable::Refused::Unreadable(e)) => (Outcome::Failed(format!("Energy-Charts: {e}")), false),
            Err(renewable::Refused::NotLicensed(e)) => (
                Outcome::HeldOff(format!("not licensed CC BY 4.0 ({e}), so not used"), REFUSED),
                true,
            ),
        },
        404 => (
            Outcome::HeldOff("Energy-Charts has no share for now".into(), HOUR),
            false,
        ),
        429 => (
            Outcome::HeldOff(
                "Energy-Charts asks for fewer requests (429)".into(),
                retry_after(&r, now),
            ),
            false,
        ),
        400 | 422 => {
            let why = prices::message(&r.body).unwrap_or_else(|| format!("HTTP {}", r.status));
            (
                Outcome::HeldOff(format!("Energy-Charts refused the request: {why}"), REFUSED),
                true,
            )
        }
        s => (Outcome::Failed(format!("Energy-Charts answered HTTP {s}")), false),
    }
}

pub(crate) fn web_outcome(
    result: Result<http::Response, String>,
    pointer: &str,
    now: i64,
) -> Outcome<web::Got> {
    let r = match result {
        Ok(r) => r,
        Err(e) => return Outcome::Failed(format!("the address cannot be reached: {e}")),
    };
    match r.status {
        200..=299 => match web::read(&r.body, pointer) {
            Ok(g) => Outcome::Ok(g),
            Err(e) => Outcome::Failed(format!("the answer cannot be used: {e}")),
        },
        429 => Outcome::HeldOff(
            "the address asks for fewer requests (429)".into(),
            retry_after(&r, now),
        ),
        s => Outcome::Failed(format!("the address answered HTTP {s}")),
    }
}

/// The host of an address, which may be shown; the rest of it is a secret.
pub(crate) fn host_of(url: &str) -> String {
    http::parse_url(url).map(|u| u.host).unwrap_or_default()
}

/// Whether a service is read on the home network: a web value at an address
/// of it (a private, loopback or link-local address, or a name only a home
/// network knows: one label, or ending `.local`, `.lan`, `.home`,
/// `.home.arpa`, `.internal`).
pub(crate) fn at_home(what: &What) -> bool {
    let What::WebValue { url, .. } = what else {
        return false;
    };
    home_host(&host_of(&url.0))
}

fn home_host(host: &str) -> bool {
    let h = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if let Ok(ip) = h.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v) => v.is_private() || v.is_loopback() || v.is_link_local(),
            std::net::IpAddr::V6(v) => {
                v.is_loopback()
                    || (v.segments()[0] & 0xfe00) == 0xfc00
                    || (v.segments()[0] & 0xffc0) == 0xfe80
            }
        };
    }
    !h.is_empty()
        && (!h.contains('.')
            || [".local", ".lan", ".home", ".home.arpa", ".internal"]
                .iter()
                .any(|s| h.ends_with(s)))
}

/// The request of a service added here.
pub(crate) fn request_for(what: &What, prices_url: &str, now: i64) -> Result<http::Request, String> {
    match what {
        What::Prices { zone, .. } => Ok(http::Request::from(&http::Get::new(
            format!("{prices_url}{}", prices::path(zone, now)),
            prices::BODY_LIMIT,
        ))),
        What::WebValue { url, header, .. } => {
            let mut r = http::Request::get(url.0.clone(), web::BODY_LIMIT)
                .private()
                .accept(ACCEPT_WEB);
            if let Some(h) = header {
                let (n, v) = web::parse_header(&h.0).ok_or("the header cannot be read")?;
                r = r.header(n, v);
            }
            Ok(r)
        }
        _ => Err("not a service of this kind".into()),
    }
}

/// How long a service's values stay fresh without a new answer.
pub(crate) fn stale_after(what: &What, default: i64) -> i64 {
    match what {
        // Day-ahead prices do not change once they are published.
        What::Prices { .. } => i64::MAX,
        // The voices of an account are read once a day; the voice it speaks in stays.
        What::Voice { .. } => i64::MAX,
        What::WebValue { every, .. } => default.max(2 * i64::from(*every) * MINUTE),
        _ => default,
    }
}

/// The next request after an answer of `cached`.
pub(crate) fn next_after(what: &What, cached: &Cached, now: i64) -> i64 {
    match what {
        What::Prices { .. } => prices::next_ask(&cached.prices, now),
        What::WebValue { every, .. } => now + i64::from(*every) * MINUTE,
        _ => now + HOUR,
    }
}

/// The values of a service at `now`, whether it covers the present, and
/// when they change next.
pub(crate) struct Values {
    pub covers: bool,
    pub change: Option<i64>,
    pub readings: Vec<(String, &'static str, &'static str, Option<Data>)>,
    /// Values whose freshness is their own, not the service's: the
    /// renewable share on a price device's `now`.
    pub own: Vec<(String, &'static str, &'static str, Option<Data>, Quality)>,
}

/// The renewable share for `now` and how fresh it is: fresh while it is
/// now's own record in an answer of the last three hours, stale for an
/// earlier record or an older answer, unknown when there is none.
pub(crate) fn share_now(series: Option<&renewable::Series>, now: i64) -> (Option<Data>, Quality) {
    match series.and_then(|s| renewable::at(s, now).map(|a| (s, a))) {
        Some((s, (v, own))) => {
            let fresh = own && now - s.taken <= STALE_AFTER;
            (
                Some(Data::Number(v)),
                if fresh { Quality::Fresh } else { Quality::Stale },
            )
        }
        None => (None, Quality::Unknown),
    }
}

/// How a price service's prices are made: its currency, how euros become
/// it, its surcharge and VAT. None for another service.
pub(crate) fn pricing<'a>(what: &'a What, kept: &'a [rates::Day]) -> Option<prices::Pricing<'a>> {
    let What::Prices {
        surcharge,
        vat,
        currency,
        rate,
        ..
    } = what
    else {
        return None;
    };
    Some(prices::Pricing {
        currency,
        rate: match rate {
            _ if currency == prices::EURO => prices::Rate::Euro,
            Some(r) => prices::Rate::Typed(*r),
            None => prices::Rate::Ecb(kept),
        },
        surcharge: *surcharge,
        vat: *vat,
    })
}

/// Whether a service converts with the European Central Bank's rates.
pub(crate) fn needs_rates(what: &What) -> bool {
    matches!(what, What::Prices { currency, rate: None, .. } if currency != prices::EURO)
}

/// The currency as the person reads it in a sentence: € for the euro, else
/// its code.
fn money_sign(currency: &str) -> &str {
    if currency == prices::EURO { "€" } else { currency }
}

/// A service's values at `now`; for prices, `which` parts (the others' are
/// as they were).
pub(crate) fn values_of(
    what: &What,
    l: &mut Live,
    now: i64,
    kept: &[rates::Day],
    which: prices::Parts,
) -> Values {
    let mut v = Values {
        covers: false,
        change: None,
        readings: Vec::new(),
        own: Vec::new(),
    };
    match what {
        What::Prices { .. } => {
            if l.cached.prices.is_empty() {
                return v;
            }
            let Some(p) = pricing(what, kept) else { return v };
            for (part, value, data) in prices::values(&l.cached.prices, now, &p, which) {
                v.readings.push((part, prices::CAPABILITY, value, data));
            }
            let (share, quality) = share_now(l.cached.renewable.as_ref(), now);
            v.own
                .push(("now".into(), renewable::CAPABILITY, "renewable", share, quality));
            v.covers = prices::covers(&l.cached.prices, now);
            v.change = Some(prices::next_change(now));
        }
        What::WebValue { .. } => {
            let Some(g) = &l.cached.web else { return v };
            v.readings.push((
                "main".into(),
                web::CAPABILITY,
                "text",
                Some(Data::Text(g.text.clone())),
            ));
            v.readings.push((
                "main".into(),
                web::CAPABILITY,
                "number",
                Some(g.number.map_or(Data::Null, Data::Number)),
            ));
            v.covers = true;
        }
        _ => {}
    }
    v
}

/// The device's maker, model, kind, description and parts.
pub(crate) fn device_of(what: &What) -> (String, &'static str, &'static str, String, Vec<Part>) {
    let main = |cap: &str| vec![Part::new("main", vec![PartCapability::new(cap)])];
    match what {
        What::Prices {
            zone,
            surcharge,
            vat,
            currency,
            rate,
        } => (
            "Energy-Charts".into(),
            "Electricity prices",
            "power_grid",
            format!(
                "The day-ahead market's prices for {} ({zone}), with a surcharge of {surcharge} {}/kWh and {vat} % VAT{}, and the renewable share of {}'s load now: data from energy-charts.info, CC BY 4.0.",
                prices::zone_name(zone),
                money_sign(currency),
                match rate {
                    _ if currency == prices::EURO => String::new(),
                    Some(r) => format!(", in {currency} at {r} {currency} per euro"),
                    None => format!(", in {currency} at the European Central Bank's daily rate"),
                },
                renewable::country_name(&renewable::country(zone)),
            ),
            {
                let values = pricing(what, &[]).map_or(&[][..], |p| p.part_values());
                prices::parts()
                    .into_iter()
                    .map(|(id, label)| {
                        let mut caps = vec![PartCapability::new(prices::CAPABILITY).with_values(values)];
                        // Now has the renewable share too.
                        if id == "now" {
                            caps.push(PartCapability::new(renewable::CAPABILITY).with_values(&["renewable"]));
                        }
                        Part::new(id, caps).label(label)
                    })
                    .collect()
            },
        ),
        What::WebValue {
            url, every, pointer, ..
        } => {
            let host = host_of(&url.0);
            let field = if pointer.is_empty() {
                "the whole answer".to_owned()
            } else {
                format!("the field {pointer}")
            };
            (
                host.clone(),
                "Value from a web address",
                "web_value",
                format!("A value from {host} ({field}), read every {every} minutes."),
                main(web::CAPABILITY),
            )
        }
        _ => (String::new(), "", "other", String::new(), Vec::new()),
    }
}

/// The zone the machine's time zone suggests, for the prices' form.
fn zone_for(time_zone: &str) -> &'static str {
    let by_city = [
        ("Europe/Vienna", "AT"),
        ("Europe/Brussels", "BE"),
        ("Europe/Zurich", "CH"),
        ("Europe/Prague", "CZ"),
        ("Europe/Berlin", "DE-LU"),
        ("Europe/Luxembourg", "DE-LU"),
        ("Europe/Copenhagen", "DK2"),
        ("Europe/Paris", "FR"),
        ("Europe/Budapest", "HU"),
        ("Europe/Rome", "IT-North"),
        ("Europe/Amsterdam", "NL"),
        ("Europe/Oslo", "NO2"),
        ("Europe/Warsaw", "PL"),
        ("Europe/Stockholm", "SE4"),
        ("Europe/Ljubljana", "SI"),
    ];
    by_city
        .iter()
        .find(|(z, _)| *z == time_zone)
        .map_or("DE-LU", |(_, c)| *c)
}

fn name_field(values: &Map<String, Value>, default: &str, example: &str) -> Value {
    let given = values.get("name").filter(|v| !v.is_null()).cloned();
    json!({"type": "string", "title": "Name", "minLength": 1, "maxLength": 60,
           "default": given.unwrap_or_else(|| json!(default)), "description": example})
}

fn number(input: &Map<String, Value>, k: &str) -> Option<f64> {
    input.get(k).and_then(Value::as_f64).filter(|v| v.is_finite())
}

fn whole(input: &Map<String, Value>, k: &str, (min, max): (u32, u32)) -> Option<u32> {
    number(input, k)
        .filter(|v| v.fract() == 0.0 && (f64::from(min)..=f64::from(max)).contains(v))
        .map(|v| v as u32)
}

/// A link as people copy it: `webcal://` read as `https://`.
fn address(s: &str) -> Result<String, String> {
    let s = s.trim();
    let s = match s.strip_prefix("webcal://") {
        Some(rest) => format!("https://{rest}"),
        None => s.to_owned(),
    };
    if s.chars().count() > web::MAX_URL {
        return Err(format!("The address is longer than {} characters.", web::MAX_URL));
    }
    http::parse_url(&s).map_err(|e| format!("The address cannot be read: {e}."))?;
    Ok(s)
}

/// Values given in a form, without its secrets, to show the form again.
fn without_secrets(input: &Map<String, Value>) -> Map<String, Value> {
    input
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "url" | "header"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

impl Module {
    pub(crate) fn extra_count(&self, state: &FlowState) -> Option<String> {
        let count = |f: fn(&What) -> bool| self.store.services.iter().filter(|s| f(&s.what)).count();
        match state {
            FlowState::Prices => (count(|w| matches!(w, What::Prices { .. })) >= MAX_PRICES)
                .then(|| format!("The module keeps at most {MAX_PRICES} price zones.")),
            FlowState::WebValue => (count(|w| matches!(w, What::WebValue { .. })) >= MAX_WEB_VALUES)
                .then(|| format!("The module keeps at most {MAX_WEB_VALUES} web values.")),
            _ => None,
        }
    }

    /// The form of a prices or web value flow. Secret fields are
    /// never given back.
    pub(crate) fn extra_form(
        &self,
        state: &FlowState,
        note: Option<String>,
        values: &Map<String, Value>,
    ) -> Step {
        let given = |k: &str| values.get(k).filter(|v| !v.is_null()).cloned();
        match state {
            FlowState::Prices => {
                let zones: Vec<String> = prices::ZONES
                    .iter()
                    .map(|(c, n)| prices::zone_choice(c, n))
                    .collect();
                let suggested = crate::machine_zone().map_or("DE-LU", |z| zone_for(&z));
                let zone = given("zone")
                    .unwrap_or_else(|| json!(prices::zone_choice(suggested, prices::zone_name(suggested))));
                let currencies: Vec<String> =
                    rates::CURRENCIES.iter().map(|(c, _)| rates::choice(c)).collect();
                Step::form(
                    "Electricity prices",
                    Some(note.unwrap_or_else(|| {
                        "Energy-Charts, by the Fraunhofer Institute for Solar Energy Systems, publishes the day-ahead market's price for every hour, in euros; tomorrow's arrive in the early afternoon. With your own surcharge and VAT added, each hour says what a kilowatt-hour costs you, in the currency of your bill. It needs the internet. Data: energy-charts.info, CC BY 4.0.".into()
                    })),
                    json!({
                        "type": "object",
                        "required": ["name", "zone", "currency", "surcharge", "vat"],
                        "order": ["name", "zone", "currency", "conversion", "rate", "surcharge", "vat"],
                        "properties": {
                            "name": name_field(values, "Electricity prices", "Such as Electricity price"),
                            "zone": {"type": "string", "title": "Market zone", "enum": zones, "default": zone,
                                     "description": "The zone of the day-ahead market your electricity is priced in: in most countries the country itself."},
                            "currency": {"type": "string", "title": "Currency of your bill", "enum": currencies,
                                         "default": given("currency").unwrap_or_else(|| json!(rates::choice(prices::EURO))),
                                         "description": "The market's prices are in euros; for a bill in another currency they are converted."},
                            "conversion": {"type": "string", "title": "Converted at", "enum": [AUTOMATIC, TYPED],
                                           "default": given("conversion").unwrap_or_else(|| json!(AUTOMATIC)),
                                           "description": "For a currency other than the euro: the European Central Bank's reference rate of each day, read every working day after 16:30 Central European time, or a rate you type."},
                            "rate": {"type": "number", "title": "Your rate", "exclusiveMinimum": 0, "maximum": MAX_RATE,
                                     "description": "With a rate you type: what 1 euro is in the currency of your bill, such as 7.46 for Danish kroner."},
                            "surcharge": {"type": "number", "title": "Surcharge per kWh", "minimum": 0, "maximum": MAX_SURCHARGE,
                                          "default": given("surcharge").unwrap_or(json!(0)),
                                          "description": "In the currency of your bill: what it adds to each kWh (network fees, levies, taxes, the supplier's margin), such as 0.12. 0 for the market's price alone. At most 2 for euros."},
                            "vat": {"type": "number", "title": "VAT in %", "minimum": 0, "maximum": 50,
                                    "default": given("vat").unwrap_or(json!(0)),
                                    "description": "Added to the price and the surcharge, such as 19 in Germany or 25 in Denmark; 0 for none."}
                        }
                    }),
                )
            }
            _ => {
                let (min, max, every) = web::EVERY;
                Step::form(
                    "A value from the web",
                    Some(note.unwrap_or_else(|| {
                        "HomeSM reads an address of your own every so often and keeps one value of its answer: a field of a JSON answer, named by a JSON pointer such as /data/0/price, or the whole answer as text. It needs the internet, or the home network for an address at home.".into()
                    })),
                    json!({
                        "type": "object",
                        "required": ["name", "url", "every"],
                        "order": ["name", "url", "pointer", "every", "header"],
                        "properties": {
                            "name": name_field(values, "Web value", "Such as Heating oil price"),
                            "url": {"type": "string", "title": "Address", "format": "password", "minLength": 8, "maxLength": web::MAX_URL,
                                    "description": "https://…, or http:// (then the address and the header travel unencrypted). It may carry a key, so it is kept only in this module's data folder."},
                            "pointer": {"type": "string", "title": "Field", "maxLength": web::MAX_POINTER,
                                        "default": given("pointer").unwrap_or(json!("")),
                                        "description": "A JSON pointer such as /data/0/price; empty for the whole answer as text."},
                            "every": {"type": "integer", "title": "Read every (minutes)", "minimum": min, "maximum": max,
                                      "default": given("every").unwrap_or(json!(every)),
                                      "description": "5 minutes to 1,440 (a day)."},
                            "header": {"type": "string", "title": "Header", "format": "password", "maxLength": 1100,
                                       "description": "Optional, as Name: value, such as Authorization: Bearer …; kept only in this module's data folder."}
                        }
                    }),
                )
            }
        }
    }

    /// Reads a form and makes the service's first request; its answer
    /// adds the device.
    pub(crate) fn extra_try(
        &mut self,
        flow_id: &str,
        state: &FlowState,
        input: &Map<String, Value>,
    ) -> Result<Step, String> {
        let name = text(input, "name");
        if name.is_empty() || name.chars().count() > 60 {
            return Err("Give it a name of up to 60 characters.".into());
        }
        let what = match state {
            FlowState::Prices => {
                let zone =
                    prices::zone_from(&text(input, "zone")).ok_or("Choose a market zone from the list.")?;
                let currency = match text(input, "currency").as_str() {
                    "" => prices::EURO,
                    c => rates::from_choice(c).ok_or("Choose the currency of your bill from the list.")?,
                };
                let euro = currency == prices::EURO;
                let rate = match text(input, "conversion").as_str() {
                    _ if euro => None,
                    "" | AUTOMATIC => None,
                    TYPED => Some(
                        number(input, "rate")
                            .filter(|r| *r > 0.0 && *r <= MAX_RATE)
                            .ok_or(format!(
                                "Type what 1 euro is in {currency}, a number above 0, such as 0.94."
                            ))?,
                    ),
                    _ => return Err("Choose how the euros are converted from the list.".into()),
                };
                let most = if euro { 2.0 } else { MAX_SURCHARGE };
                let surcharge = number(input, "surcharge")
                    .filter(|v| (0.0..=most).contains(v))
                    .ok_or(if euro {
                        "The surcharge is a number of euros per kWh from 0 to 2, such as 0.12.".to_owned()
                    } else {
                        format!(
                            "The surcharge is a number of {currency} per kWh from 0 to 10,000, such as 0.12."
                        )
                    })?;
                let vat = number(input, "vat")
                    .filter(|v| (0.0..=50.0).contains(v))
                    .ok_or("VAT is a number of percent from 0 to 50.")?;
                What::Prices {
                    zone: zone.to_owned(),
                    surcharge: (surcharge * 100_000.0).round() / 100_000.0,
                    vat: (vat * 100.0).round() / 100.0,
                    currency: currency.to_owned(),
                    rate: rate.map(|r| (r * 1_000_000.0).round() / 1_000_000.0),
                }
            }
            _ => {
                let url = address(&text(input, "url"))?;
                let pointer = text(input, "pointer");
                if !web::valid_pointer(&pointer) {
                    return Err(
                        "The field is a JSON pointer that begins with /, such as /data/0/price, or empty."
                            .into(),
                    );
                }
                let (min, max, _) = web::EVERY;
                let every = whole(input, "every", (min, max)).ok_or("Read it every 5 to 1,440 minutes.")?;
                let header = Some(text(input, "header")).filter(|h| !h.is_empty());
                if let Some(h) = &header
                    && web::parse_header(h).is_none()
                {
                    return Err(
                        "Write the header as Name: value, on one line (not Host or Content-Type).".into(),
                    );
                }
                What::WebValue {
                    url: Key(url),
                    every,
                    pointer,
                    header: header.map(Key),
                }
            }
        };
        let mut req = request_for(&what, &self.urls.prices, now_ms())?;
        if matches!(what, What::WebValue { .. }) {
            req = req.timeout(FETCH_TIMEOUT);
        }
        let job = Job {
            purpose: Purpose::Check(flow_id.to_owned()),
            req,
        };
        if self.jobs.try_send(job).is_err() {
            return Err("The module is busy with other requests; try again in a minute.".into());
        }
        let step = checking(&what);
        if let Some(f) = self.flows.get_mut(flow_id) {
            f.state = FlowState::Checking {
                name,
                what,
                values: without_secrets(input),
                form: Box::new(state.clone()),
            };
            f.at = Instant::now();
        }
        Ok(step)
    }

    /// The answer to a set-up's first request: the device is added, or the
    /// person hears what went wrong.
    pub(crate) fn on_check(&mut self, flow_id: &str, result: Result<http::Response, String>) {
        let Some(FlowState::Checking {
            name,
            what,
            values,
            form,
        }) = self.flows.get(flow_id).map(|f| f.state.clone())
        else {
            return;
        };
        let now = now_ms();
        let fail =
            |title: &str, text: String| (Step::error(title, Some(format!("{}.", capitalised(&text)))), None);
        let (step, first): (Step, Option<Cached>) = match &what {
            What::Prices { zone, currency, .. } => match prices_outcome(result, now) {
                Outcome::Ok(hours) if prices::covers(&hours, now) => {
                    let t0 = now.div_euclid(HOUR) * HOUR;
                    let hour = hours.iter().find(|h| h.t == t0).copied();
                    let spot = hour.map_or(0.0, |h| h.eur_mwh);
                    let p =
                        pricing(&what, &self.rates).and_then(|p| Some((p.price(&hour?)?, p.rate_at(t0)?.0)));
                    let costs = match p {
                        Some((price, _)) if currency == prices::EURO => format!(
                            "This hour a kilowatt-hour costs {price:.4} € with your surcharge and VAT (the market's price is {spot} €/MWh)."
                        ),
                        Some((price, rate)) => format!(
                            "This hour a kilowatt-hour costs {price:.4} {currency} with your surcharge and VAT (the market's price is {spot} €/MWh, at {rate} {currency} per euro)."
                        ),
                        None => format!(
                            "The market's price this hour is {spot} €/MWh; the prices in {currency} follow once the European Central Bank's rate is read."
                        ),
                    };
                    let text = format!(
                        "{costs} Tomorrow's prices arrive in the early afternoon. Data: energy-charts.info, CC BY 4.0."
                    );
                    (
                        Step::done(format!("{name} added"), Some(text)),
                        Some(Cached {
                            prices: hours,
                            ..Cached::default()
                        }),
                    )
                }
                Outcome::Ok(_) => fail(
                    "No prices for now",
                    format!("Energy-Charts has no price for this hour in the zone {zone}; try again later"),
                ),
                Outcome::Failed(e) | Outcome::HeldOff(e, _) => fail("The prices cannot be read", e),
            },
            What::WebValue { pointer, .. } => match web_outcome(result, pointer, now) {
                Outcome::Ok(got) => (
                    Step::done(
                        format!("{name} added"),
                        Some(format!("The address gave {}.", got.text)),
                    ),
                    Some(Cached {
                        web: Some(got),
                        ..Cached::default()
                    }),
                ),
                Outcome::Failed(e) | Outcome::HeldOff(e, _) => fail("The value cannot be read", e),
            },
            _ => return,
        };
        match first {
            Some(cached) => {
                self.flows.remove(flow_id);
                let prefix = match what {
                    What::Prices { .. } => "prices",
                    _ => "web",
                };
                let id = format!("{prefix}_{}", homesm_base::ids::random(6));
                let s = Service { id: id.clone(), what };
                let next = next_after(&s.what, &cached, now);
                self.store.services.push(s.clone());
                self.save();
                self.names.insert(id.clone(), name);
                self.add_live(&s, cached, next);
                self.announce(&s);
                tracing::info!("added {id}");
                if let What::Prices { currency, .. } = &s.what
                    && needs_rates(&s.what)
                {
                    self.want_rates(currency);
                }
                self.succeeded(&id, next);
                self.report_health();
            }
            None => {
                if let Some(f) = self.flows.get_mut(flow_id) {
                    f.state = FlowState::CheckAgain { form, values };
                    f.at = Instant::now();
                }
            }
        }
        self.notifier
            .setup_updated(SetupStep::new(flow_id.to_owned(), step));
    }

    // ------------------------------------------------------------ answers

    fn apply<T>(&mut self, id: &str, outcome: Outcome<T>, keep: impl FnOnce(&mut Cached, T)) -> bool {
        match outcome {
            Outcome::Ok(v) => {
                let now = now_ms();
                let Some(s) = self.service(id).cloned() else {
                    return false;
                };
                let Some(l) = self.live.get_mut(id) else {
                    return false;
                };
                keep(&mut l.cached, v);
                let next = next_after(&s.what, &l.cached, now);
                self.succeeded(id, next);
                true
            }
            Outcome::Failed(e) => {
                self.failed(id, e);
                false
            }
            Outcome::HeldOff(e, ms) => {
                self.held_off(id, e, ms);
                false
            }
        }
    }

    pub(crate) fn on_prices(&mut self, id: &str, result: Result<http::Response, String>) {
        let now = now_ms();
        let outcome = prices_outcome(result, now);
        self.apply(id, outcome, |c, hours| {
            c.prices = prices::merge(&c.prices, hours, now);
        });
    }

    /// A web value's answer; `op` is the command `fetch` that asked for it.
    pub(crate) fn on_web(
        &mut self,
        id: &str,
        result: Result<http::Response, String>,
        op: Option<(String, Cause)>,
    ) {
        let now = now_ms();
        let Some(What::WebValue { pointer, url, .. }) = self.service(id).map(|s| s.what.clone()) else {
            if let Some((op, _)) = op {
                self.notifier
                    .operation(Operation::new(&op, OpState::Failed).error("the web value was removed"));
            }
            return;
        };
        let outcome = web_outcome(result, &pointer, now);
        let error = match &outcome {
            Outcome::Ok(_) => None,
            Outcome::Failed(e) | Outcome::HeldOff(e, _) => Some(e.clone()),
        };
        if let (Some((_, cause)), None) = (&op, &error)
            && let Some(l) = self.live.get_mut(id)
        {
            l.cause = Some(cause.clone());
        }
        self.apply(id, outcome, |c, got| c.web = Some(got));
        if let Some((op, _)) = op {
            let o = match error {
                None => {
                    Operation::new(&op, OpState::Confirmed).evidence(format!("{} answered", host_of(&url.0)))
                }
                Some(e) => {
                    Operation::new(&op, OpState::Failed).error(e.chars().take(300).collect::<String>())
                }
            };
            self.notifier.operation(o);
        }
    }

    /// `fetch` of a web value: checked at once, then the address is read.
    pub(crate) fn web_command(&mut self, p: CommandParams, reply: Reply<()>) {
        let refuse = |c: i32, m: String| Err(RpcError::new(c, m));
        let what = self.service(&p.device).map(|s| s.what.clone());
        let answer = match &what {
            Some(w @ What::WebValue { .. }) => {
                if p.part != "main" {
                    refuse(
                        code::UNKNOWN_DEVICE,
                        format!("a web value has no part {}", p.part),
                    )
                } else if p.capability != web::CAPABILITY || p.command != "fetch" {
                    refuse(
                        code::UNSUPPORTED_COMMAND,
                        format!("a web value has no command {}.{}", p.capability, p.command),
                    )
                } else if !p.args.is_empty() {
                    refuse(code::INVALID_ARGUMENTS, "fetch takes no arguments".into())
                } else {
                    match request_for(w, &self.urls.prices, now_ms()) {
                        Err(e) => refuse(code::INTERNAL, e),
                        Ok(req) => {
                            let req = req.timeout(
                                FETCH_TIMEOUT.min(std::time::Duration::from_millis(p.deadline_ms.max(100))),
                            );
                            let job = Job {
                                purpose: Purpose::Fetch {
                                    id: p.device.clone(),
                                    op: p.op.clone(),
                                    cause: p.cause.clone(),
                                },
                                req,
                            };
                            if self.jobs.try_send(job).is_ok() {
                                Ok(())
                            } else {
                                refuse(code::BUSY, "the module is busy with other requests".into())
                            }
                        }
                    }
                }
            }
            _ => refuse(
                code::UNSUPPORTED_COMMAND,
                "online services take no commands".into(),
            ),
        };
        let _ = reply.send(answer);
    }
}

/// The waiting step while a set-up's first request is out.
pub(crate) fn checking(what: &What) -> Step {
    match what {
        What::Prices { .. } => waiting(
            "Asking Energy-Charts",
            Some("The prices of this hour and the next are being read.".into()),
        ),
        _ => waiting("Reading the address", Some("Its answer is being read.".into())),
    }
}

fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn web_values_at_home() {
        for h in [
            "192.168.1.40",
            "10.0.0.2",
            "172.20.1.1",
            "127.0.0.1",
            "169.254.3.4",
            "[fd12::5]",
            "[fe80::1]",
            "inverter",
            "meter.local",
            "nas.lan",
            "pv.home.arpa",
            "x.internal",
        ] {
            assert!(home_host(h), "{h}");
        }
        for h in [
            "api.example.org",
            "8.8.8.8",
            "[2a00:1450::1]",
            "local.example.com",
            "",
        ] {
            assert!(!home_host(h), "{h}");
        }
    }

    #[test]
    fn addresses_and_makers() {
        assert_eq!(
            address("webcal://p52-caldav.icloud.com/published/2/abc").unwrap(),
            "https://p52-caldav.icloud.com/published/2/abc"
        );
        assert!(address("ftp://x").is_err());
        assert!(address("https://user:pw@host/x").is_err());
        assert_eq!(zone_for("Europe/Vienna"), "AT");
        assert_eq!(zone_for("America/Chicago"), "DE-LU");
        let mut input = Map::new();
        input.insert("url".into(), json!("https://secret"));
        input.insert("header".into(), json!("X-Key: 1"));
        input.insert("name".into(), json!("Mine"));
        assert_eq!(without_secrets(&input).keys().collect::<Vec<_>>(), ["name"]);
        let w = What::WebValue {
            url: Key("https://example.org/v?key=SECRET".into()),
            every: 5,
            pointer: String::new(),
            header: Some(Key("Authorization: Bearer SECRET2".into())),
        };
        let r = request_for(&w, "", 0).unwrap();
        assert!(r.private);
        assert_eq!(
            r.headers,
            [("authorization".to_owned(), "Bearer SECRET2".to_owned())]
        );
        assert!(!format!("{r:?} {w:?}").contains("SECRET"));
        assert_eq!(stale_after(&w, 3 * HOUR), 3 * HOUR);
    }
}
