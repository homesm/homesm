//! Tariffs per home (docs/contracts/api.md, "Tariffs"; architecture.md,
//! "Energy"): what each medium costs a home, each tariff valid from a local
//! day of the home's time zone. Here: the model and its check, its storage
//! in `home.db` (`tariff`, a row per home, medium and day; `tariff_home`,
//! a home's currency and billing days), the evaluation `GET /energy` and
//! `GET /system` price by, the simple form of `PATCH /system`, the presets
//! of a device price, and the API.
//!
//! A home without tariffs of its own uses the first home's, the
//! installation's default, as a home's time zone falls back to the
//! installation's. Every medium is stored; electricity is evaluated here,
//! the other media by the steps that bring them, against the same model.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::routing::get;
use homesm_base::time::{DAY, MINUTE, civil_from_days, days_from_civil, days_in_month, weekday};
use homesm_base::tz::TimeZone;
use rusqlite::{Connection, params};
use serde_json::{Map, Value as Json, json};

use crate::api::{ApiError, Auth, Principal, R, St, ok};
use crate::core::{Core, lock};
use crate::model::{FIRST_HOME, Model, Right};

/// The media a home has tariffs for, in the order the API gives them.
pub const MEDIA: [&str; 5] = ["electricity", "electricity_export", "gas", "water", "heat"];
/// The medium `GET /energy` prices now.
pub const ELECTRICITY: &str = "electricity";
pub const EXPORT: &str = "electricity_export";
const GAS: &str = "gas";
/// Tariffs of one medium at most.
pub const MAX_TARIFFS: usize = 50;
/// Bands of one time-of-use tariff at most.
pub const MAX_BANDS: usize = 24;
/// A price per unit, at most and (negative) at least.
pub const MAX_PRICE: f64 = 100_000.0;
/// A standing charge or a capacity fee, at most.
pub const MAX_CHARGE: f64 = 1_000_000.0;
/// A device price's factor, at most and (negative) at least.
pub const MAX_FACTOR: f64 = 1_000.0;
/// An export price's share of the import price, at most.
pub const MAX_SHARE: f64 = 1.5;
/// A gas's calorific value, at most, in kWh per m³.
pub const MAX_CALORIFIC: f64 = 100.0;
/// A stepped capacity fee's steps, at most.
pub const MAX_STEPS: usize = 20;
/// A capacity fee's step's top, at most, in kW.
pub const MAX_STEP_KW: f64 = 100_000.0;
/// A capacity fee's least kW billed, at most.
pub const MAX_MIN_KW: f64 = 100.0;
/// The format of the stored documents.
pub const FORMAT: i64 = 1;
/// Quarter hours of a day.
const QUARTERS: usize = 96;
const QUARTER: i64 = 15 * MINUTE;
/// How far a `daily_charge` of `PATCH /system` may be from today's share
/// and still be the same: half the fourth decimal a settings page shows.
const SAME_DAILY: f64 = 0.000_05 + 1e-12;

// ------------------------------------------------------------------ the model

/// What a standing charge is per.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Per {
    Day,
    Month,
    Year,
}

impl Per {
    fn as_str(self) -> &'static str {
        match self {
            Per::Day => "day",
            Per::Month => "month",
            Per::Year => "year",
        }
    }
    fn parse(s: &str) -> Option<Per> {
        Some(match s {
            "day" => Per::Day,
            "month" => Per::Month,
            "year" => Per::Year,
            _ => return None,
        })
    }
}

/// A standing charge, spread per local day.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Standing {
    pub amount: f64,
    pub per: Per,
}

/// The days a band of a time-of-use tariff is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Days {
    Weekdays,
    Weekend,
    EveryDay,
}

impl Days {
    fn as_str(self) -> &'static str {
        match self {
            Days::Weekdays => "weekdays",
            Days::Weekend => "weekend",
            Days::EveryDay => "every_day",
        }
    }
    fn parse(s: &str) -> Option<Days> {
        Some(match s {
            "weekdays" => Days::Weekdays,
            "weekend" => Days::Weekend,
            "every_day" => Days::EveryDay,
            _ => return None,
        })
    }
    /// Whether it is for a weekday (`weekend` false) or a weekend day.
    fn holds(self, weekend: bool) -> bool {
        match self {
            Days::Weekdays => !weekend,
            Days::Weekend => weekend,
            Days::EveryDay => true,
        }
    }
}

/// A band of a time-of-use tariff: its quarter hours of the day, from
/// `from` (0 to 95) up to `to` (1 to 96, 96 being midnight at the day's
/// end); a `to` before `from` runs across midnight.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Band {
    pub days: Days,
    pub from: usize,
    pub to: usize,
    pub per_unit: f64,
}

impl Band {
    fn covers(&self, quarter: usize) -> bool {
        if self.from < self.to {
            (self.from..self.to).contains(&quarter)
        } else {
            quarter >= self.from || quarter < self.to
        }
    }
    fn quarters(&self) -> Vec<usize> {
        (0..QUARTERS).filter(|q| self.covers(*q)).collect()
    }
}

/// What a capacity fee's kW figure is worked out from (capacity.rs counts
/// it): the mean of the month's 3 highest hours on different days, its
/// highest quarter hour, or the mean of the last 12 months' highest
/// quarter hours (Flanders').
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    Top3HoursMonth,
    TopQuarterHourMonth,
    Mean12MonthlyPeaks,
}

impl Basis {
    fn as_str(self) -> &'static str {
        match self {
            Basis::Top3HoursMonth => "top3_hours_month",
            Basis::TopQuarterHourMonth => "top_quarter_hour_month",
            Basis::Mean12MonthlyPeaks => "mean_12_monthly_peaks",
        }
    }
    fn parse(s: &str) -> Option<Basis> {
        Some(match s {
            "top3_hours_month" => Basis::Top3HoursMonth,
            "top_quarter_hour_month" => Basis::TopQuarterHourMonth,
            "mean_12_monthly_peaks" => Basis::Mean12MonthlyPeaks,
            _ => return None,
        })
    }
}

/// How a capacity fee charges its kW figure.
#[derive(Debug, Clone, PartialEq)]
pub enum CapacityCharge {
    /// An amount per kW.
    PerKw(f64),
    /// Steps by kW (Norway's), each `(up_to_kw, amount)`, the tops rising
    /// and the last without one: the fee is the amount of the step the
    /// figure falls in, above the step before's top up to its own.
    Steps(Vec<(Option<f64>, f64)>),
}

/// A capacity fee, electricity only (capacity.rs counts it).
#[derive(Debug, Clone, PartialEq)]
pub struct CapacityFee {
    pub charge: CapacityCharge,
    pub basis: Basis,
    /// What its amounts are per: a month (none, the default, or
    /// [`Per::Month`]), or a year ([`Per::Year`]), a twelfth each month.
    pub per: Option<Per>,
    /// The least kW billed: the kW billed is the larger of the figure and
    /// it.
    pub min_kw: Option<f64>,
}

impl CapacityFee {
    fn json(&self) -> Json {
        let mut v = json!({ "basis": self.basis.as_str() });
        match &self.charge {
            CapacityCharge::PerKw(x) => v["per_kw"] = json!(x),
            CapacityCharge::Steps(steps) => {
                v["steps"] = steps
                    .iter()
                    .map(|(up_to, amount)| json!({ "up_to_kw": up_to, "amount": amount }))
                    .collect();
            }
        }
        if let Some(p) = self.per {
            v["per"] = json!(p.as_str());
        }
        if let Some(k) = self.min_kw {
            v["min_kw"] = json!(k);
        }
        v
    }
}

/// A tariff's price.
#[derive(Debug, Clone, PartialEq)]
pub enum Price {
    Fixed(f64),
    TimeOfUse {
        bands: Vec<Band>,
        holidays_as_weekend: bool,
    },
    /// A device's hourly price × `factor` + `surcharge`, × (1 + `vat` ÷
    /// 100); `fallback` for an hour it gave none.
    Device {
        device: String,
        factor: f64,
        surcharge: f64,
        vat: f64,
        fallback: f64,
    },
    /// Export only: a share of the import price of the same hour.
    Share(f64),
}

impl Price {
    /// The kind `GET /energy`'s `price` says for it.
    fn answer_kind(&self) -> &'static str {
        match self {
            Price::Fixed(_) => "fixed",
            Price::TimeOfUse { .. } => "time_of_use",
            Price::Device { .. } => "hourly",
            Price::Share(_) => "share",
        }
    }
    fn json(&self) -> Json {
        match self {
            Price::Fixed(p) => json!({ "kind": "fixed", "per_unit": p }),
            Price::TimeOfUse {
                bands,
                holidays_as_weekend,
            } => json!({
                "kind": "time_of_use",
                "bands": bands.iter().map(|b| json!({
                    "days": b.days.as_str(), "from": clock(b.from), "to": clock(b.to), "per_unit": b.per_unit,
                })).collect::<Vec<_>>(),
                "holidays_as_weekend": holidays_as_weekend,
            }),
            Price::Device {
                device,
                factor,
                surcharge,
                vat,
                fallback,
            } => json!({
                "kind": "device", "device": device, "factor": factor, "surcharge": surcharge,
                "vat": vat, "fallback": fallback,
            }),
            Price::Share(s) => json!({ "kind": "share", "share": s }),
        }
    }
}

/// One tariff of a medium.
#[derive(Debug, Clone, PartialEq)]
pub struct Tariff {
    /// The local day it holds from (days since 1970); none: from the start.
    pub valid_from: Option<i64>,
    pub price: Price,
    pub standing: Option<Standing>,
    pub capacity_fee: Option<CapacityFee>,
    pub calorific_value: Option<f64>,
}

impl Tariff {
    /// As the API gives it, without `valid_from` when `with_day` is false
    /// (a stored row keeps it in its key).
    fn json(&self, with_day: bool) -> Json {
        let mut v = json!({ "price": self.price.json() });
        if with_day {
            v["valid_from"] = self.valid_from.map_or(Json::Null, |d| json!(date(d)));
        }
        if let Some(s) = self.standing {
            v["standing_charge"] = json!({ "amount": s.amount, "per": s.per.as_str() });
        }
        if let Some(f) = &self.capacity_fee {
            v["capacity_fee"] = f.json();
        }
        if let Some(c) = self.calorific_value {
            v["calorific_value"] = json!(c);
        }
        v
    }
}

/// One medium's tariffs, ordered by the day each holds from, and its
/// billing day.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Medium {
    pub billing_day: Option<u32>,
    pub tariffs: Vec<Tariff>,
}

/// A home's tariffs: its currency and each medium's.
#[derive(Debug, Clone, PartialEq)]
pub struct Tariffs {
    pub currency: String,
    pub media: BTreeMap<&'static str, Medium>,
}

impl Tariffs {
    /// The media as the API gives them, in [`MEDIA`]'s order.
    fn media_json(&self) -> Json {
        let mut out = Map::new();
        for m in MEDIA {
            let Some(x) = self.media.get(m) else { continue };
            let mut v = json!({ "tariffs": x.tariffs.iter().map(|t| t.json(true)).collect::<Vec<_>>() });
            if let Some(d) = x.billing_day {
                v["billing_day"] = json!(d);
            }
            out.insert(m.to_owned(), v);
        }
        Json::Object(out)
    }

    /// The version the record of changes and the package keep.
    pub fn version(&self) -> Json {
        json!({ "format": FORMAT, "currency": self.currency, "media": self.media_json() })
    }

    /// A medium's tariffs; none when it has none.
    pub fn of(&self, medium: &str) -> &[Tariff] {
        self.media.get(medium).map_or(&[], |m| m.tariffs.as_slice())
    }
}

/// Every home's own tariffs, in the home model, read at start and replaced
/// whole when they are set.
#[derive(Debug, Default, Clone)]
pub struct Store {
    homes: BTreeMap<String, Arc<Tariffs>>,
}

impl Store {
    /// The tariffs a home uses, with whether they are its own: its own,
    /// else the first home's; none when neither has any.
    pub fn of(&self, home: &str) -> Option<(Arc<Tariffs>, bool)> {
        match self.homes.get(home) {
            Some(t) => Some((t.clone(), true)),
            None => self.homes.get(FIRST_HOME).map(|t| (t.clone(), false)),
        }
    }
    /// Whether a home has tariffs of its own.
    pub fn own(&self, home: &str) -> bool {
        self.homes.contains_key(home)
    }
    /// The homes whose own tariffs have a device price naming `device`.
    pub fn naming(&self, device: &str) -> Vec<(String, Arc<Tariffs>)> {
        self.homes
            .iter()
            .filter(|(_, t)| devices_of(t).iter().any(|d| d == device))
            .map(|(h, t)| (h.clone(), t.clone()))
            .collect()
    }
    /// A home's own tariffs set, or taken away (none).
    pub fn set(&mut self, home: &str, t: Option<Tariffs>) {
        match t {
            Some(t) => {
                self.homes.insert(home.to_owned(), Arc::new(t));
            }
            None => {
                self.homes.remove(home);
            }
        }
    }
}

// ------------------------------------------------------------------ days and times

/// `YYYY-MM-DD` of a day count.
pub(crate) fn date(d: i64) -> String {
    let (y, m, dd) = civil_from_days(d);
    format!("{y:04}-{m:02}-{dd:02}")
}

/// A real date `YYYY-MM-DD` as a day count.
pub(crate) fn parse_date(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !s
            .bytes()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    {
        return None;
    }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let m: u32 = s.get(5..7)?.parse().ok()?;
    let d: u32 = s.get(8..10)?.parse().ok()?;
    ((1..=12).contains(&m) && (1..=days_in_month(y, m)).contains(&d)).then(|| days_from_civil(y, m, d))
}

/// `HH:MM` of a quarter hour of the day (96: `24:00`).
fn clock(q: usize) -> String {
    format!("{:02}:{:02}", q / 4, (q % 4) * 15)
}

/// A quarter hour of the day of `HH:MM`, `24:00` (96) only when `end`;
/// digits only, so no sign slips through.
fn parse_clock(s: &str, end: bool) -> Option<usize> {
    let (h, m) = s.split_once(':')?;
    if h.len() != 2 || m.len() != 2 || !h.bytes().chain(m.bytes()).all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (h, m): (usize, usize) = (h.parse().ok()?, m.parse().ok()?);
    if m % 15 != 0 || m >= 60 {
        return None;
    }
    match (h, m) {
        (24, 0) if end => Some(QUARTERS),
        (0..=23, _) => Some(h * 4 + m / 15),
        _ => None,
    }
}

/// The local days a standing charge per `per` is spread over that hold a
/// local day, its first and the first after it: the day; a month's fee the
/// home's billing cycle with a billing day set (`billing_day`), the
/// calendar month without one; a year's fee its calendar year.
fn charged_over(per: Per, day: i64, billing_day: Option<u32>) -> (i64, i64) {
    match per {
        Per::Day => (day, day + 1),
        Per::Month => super::periods::billing_days(billing_day.unwrap_or(1), day),
        Per::Year => {
            let y = civil_from_days(day).0;
            (days_from_civil(y, 1, 1), days_from_civil(y + 1, 1, 1))
        }
    }
}

/// A standing charge's share of one local day, of a home whose billing
/// day is `billing_day`.
fn day_share(s: &Standing, day: i64, billing_day: Option<u32>) -> f64 {
    let (a, b) = charged_over(s.per, day, billing_day);
    s.amount / (b - a).max(1) as f64
}

/// The tariff of `list` in force on a local day: the one whose `valid_from`
/// is the latest on or before it.
pub fn in_force(list: &[Tariff], day: i64) -> Option<usize> {
    let mut out = None;
    for (i, t) in list.iter().enumerate() {
        match t.valid_from {
            Some(d) if d > day => break,
            _ => out = Some(i),
        }
    }
    out
}

/// The standing charges of the local days `days` (one after another), each
/// at the tariff in force that day, and how many days had one. A month's
/// fee is spread over the home's billing cycle where it has a billing day
/// (`billing_day`), else over the calendar month, a year's over the
/// calendar year: a cycle, month or year whose every day is among them
/// takes exactly its fee. None when no tariff of `list` has a standing
/// charge.
pub fn standing_charges(list: &[Tariff], days: &[i64], billing_day: Option<u32>) -> Option<(f64, usize)> {
    if list.iter().all(|t| t.standing.is_none()) {
        return None;
    }
    let (mut total, mut charged, mut i) = (0.0, 0, 0);
    while i < days.len() {
        let d = days[i];
        let Some((k, s)) = in_force(list, d).and_then(|k| list[k].standing.map(|s| (k, s))) else {
            i += 1;
            continue;
        };
        let over = charged_over(s.per, d, billing_day);
        let mut j = i + 1;
        while j < days.len()
            && in_force(list, days[j]) == Some(k)
            && charged_over(s.per, days[j], billing_day) == over
        {
            j += 1;
        }
        let n = j - i;
        let whole = usize::try_from(over.1 - over.0).unwrap_or(1).max(1);
        total += match s.per {
            Per::Day => s.amount * n as f64,
            _ if n == whole => s.amount,
            _ => s.amount * n as f64 / whole as f64,
        };
        charged += n;
        i = j;
    }
    Some((total, charged))
}

// ------------------------------------------------------------------ the check

fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

fn invalid(at: impl Into<String>, msg: impl Into<String>) -> ApiError {
    ApiError::invalid(at, msg)
}

/// An object whose members are among `keys`, else `invalid` at the first
/// other member.
fn object<'a>(v: &'a Json, at: &str, keys: &[&str], what: &str) -> Result<&'a Map<String, Json>, ApiError> {
    let o = v
        .as_object()
        .ok_or_else(|| invalid(at, format!("{what} is an object")))?;
    if let Some(k) = o.keys().find(|k| !keys.contains(&k.as_str())) {
        return Err(invalid(
            format!("{at}/{}", escape(k)),
            format!("not a field of {what}"),
        ));
    }
    Ok(o)
}

/// A number of `o` from `lo` to `hi`; none when it is left out.
fn number(o: &Map<String, Json>, key: &str, at: &str, lo: f64, hi: f64) -> Result<Option<f64>, ApiError> {
    match o.get(key) {
        None => Ok(None),
        Some(v) => v
            .as_f64()
            .filter(|x| x.is_finite() && (lo..=hi).contains(x))
            .map(Some)
            .ok_or_else(|| invalid(format!("{at}/{key}"), format!("a number from {lo} to {hi}"))),
    }
}

fn needed(o: &Map<String, Json>, key: &str, at: &str, lo: f64, hi: f64) -> Result<f64, ApiError> {
    number(o, key, at, lo, hi)?.ok_or_else(|| {
        invalid(
            format!("{at}/{key}"),
            format!("a number from {lo} to {hi} is needed"),
        )
    })
}

fn text<'a>(o: &'a Map<String, Json>, key: &str, at: &str) -> Result<&'a str, ApiError> {
    o.get(key)
        .and_then(Json::as_str)
        .ok_or_else(|| invalid(format!("{at}/{key}"), "a text is needed"))
}

fn currency(s: &str) -> bool {
    s.len() == 3 && s.bytes().all(|c| c.is_ascii_uppercase())
}

/// A home's tariffs as the API takes them (`EnergyTariffsSettings`), each
/// fault refused at its JSON pointer; a stored version may carry its
/// `format` too. A device price's device is checked against the home with
/// [`check_devices`].
pub fn parse(v: &Json, stored: bool) -> Result<Tariffs, ApiError> {
    let keys: &[&str] = if stored {
        &["format", "currency", "media"]
    } else {
        &["currency", "media"]
    };
    let o = object(v, "", keys, "the tariffs")?;
    let cur = text(o, "currency", "")?;
    if !currency(cur) {
        return Err(invalid("/currency", "an ISO 4217 code such as EUR"));
    }
    let media_v = o
        .get("media")
        .ok_or_else(|| invalid("/media", "the media are needed"))?;
    let mo = object(media_v, "/media", &MEDIA, "the media")?;
    let mut media = BTreeMap::new();
    for medium in MEDIA {
        let Some(mv) = mo.get(medium) else { continue };
        let at = format!("/media/{medium}");
        let m = parse_medium(medium, mv, &at)?;
        // A medium with nothing is one left out, as it is kept.
        if !m.tariffs.is_empty() || m.billing_day.is_some() {
            media.insert(medium, m);
        }
    }
    Ok(Tariffs {
        currency: cur.to_owned(),
        media,
    })
}

fn parse_medium(medium: &'static str, v: &Json, at: &str) -> Result<Medium, ApiError> {
    let o = object(v, at, &["billing_day", "tariffs"], "a medium's tariffs")?;
    let billing_day = match o.get("billing_day") {
        None | Some(Json::Null) => None,
        Some(d) => Some(
            d.as_u64()
                .filter(|d| (1..=31).contains(d))
                .and_then(|d| u32::try_from(d).ok())
                .ok_or_else(|| invalid(format!("{at}/billing_day"), "a day of the month, 1 to 31"))?,
        ),
    };
    let list = o
        .get("tariffs")
        .and_then(Json::as_array)
        .ok_or_else(|| invalid(format!("{at}/tariffs"), "a list of tariffs is needed"))?;
    if list.len() > MAX_TARIFFS {
        return Err(invalid(format!("{at}/tariffs"), "at most 50 tariffs"));
    }
    let mut tariffs: Vec<Tariff> = Vec::with_capacity(list.len());
    for (i, t) in list.iter().enumerate() {
        let tat = format!("{at}/tariffs/{i}");
        let tariff = parse_tariff(medium, t, &tat)?;
        match (tariffs.last().map(|x| x.valid_from), tariff.valid_from) {
            (Some(_), None) => {
                return Err(invalid(
                    format!("{tat}/valid_from"),
                    "only the first tariff may hold from the start (null), and only one",
                ));
            }
            (Some(Some(before)), Some(d)) if d == before => {
                return Err(invalid(
                    format!("{tat}/valid_from"),
                    "two tariffs from the same day",
                ));
            }
            (Some(Some(before)), Some(d)) if d < before => {
                return Err(invalid(
                    format!("{tat}/valid_from"),
                    "the tariffs in the order of their days: this day is before the tariff's before it",
                ));
            }
            _ => {}
        }
        tariffs.push(tariff);
    }
    Ok(Medium { billing_day, tariffs })
}

fn parse_tariff(medium: &'static str, v: &Json, at: &str) -> Result<Tariff, ApiError> {
    let o = object(
        v,
        at,
        &[
            "valid_from",
            "price",
            "standing_charge",
            "capacity_fee",
            "calorific_value",
        ],
        "a tariff",
    )?;
    let valid_from = match o.get("valid_from") {
        Some(Json::Null) => None,
        Some(Json::String(s)) => Some(
            parse_date(s)
                .ok_or_else(|| invalid(format!("{at}/valid_from"), "a real date such as 2026-12-01"))?,
        ),
        _ => {
            return Err(invalid(
                format!("{at}/valid_from"),
                "a date such as 2026-12-01, or null for from the start",
            ));
        }
    };
    let pat = format!("{at}/price");
    let price = parse_price(
        medium,
        o.get("price").ok_or_else(|| invalid(&pat, "a price is needed"))?,
        &pat,
    )?;
    let standing = match o.get("standing_charge") {
        None | Some(Json::Null) => None,
        Some(s) => {
            let sat = format!("{at}/standing_charge");
            let so = object(s, &sat, &["amount", "per"], "a standing charge")?;
            let amount = needed(so, "amount", &sat, 0.0, MAX_CHARGE)?;
            let per = so
                .get("per")
                .and_then(Json::as_str)
                .and_then(Per::parse)
                .ok_or_else(|| invalid(format!("{sat}/per"), "day, month or year"))?;
            Some(Standing { amount, per })
        }
    };
    let capacity_fee = match o.get("capacity_fee") {
        None | Some(Json::Null) => None,
        Some(c) => {
            let cat = format!("{at}/capacity_fee");
            if medium != ELECTRICITY {
                return Err(invalid(cat, "a capacity fee is for electricity only"));
            }
            Some(parse_capacity_fee(c, &cat)?)
        }
    };
    let calorific_value = match o.get("calorific_value") {
        None | Some(Json::Null) => None,
        Some(c) => {
            let cat = format!("{at}/calorific_value");
            if medium != GAS {
                return Err(invalid(cat, "a calorific value is for gas only"));
            }
            Some(
                c.as_f64()
                    .filter(|x| x.is_finite() && *x > 0.0 && *x <= MAX_CALORIFIC)
                    .ok_or_else(|| invalid(cat, "kWh per m³, more than 0 and at most 100"))?,
            )
        }
    };
    Ok(Tariff {
        valid_from,
        price,
        standing,
        capacity_fee,
        calorific_value,
    })
}

/// A capacity fee: exactly one of `per_kw` and `steps`, its `basis`, `per`
/// month (the default) or year, and its least kW billed (`min_kw`).
fn parse_capacity_fee(c: &Json, at: &str) -> Result<CapacityFee, ApiError> {
    let co = object(
        c,
        at,
        &["per_kw", "steps", "basis", "per", "min_kw"],
        "a capacity fee",
    )?;
    let given = |k: &str| co.get(k).filter(|v| !v.is_null());
    let charge = match (given("per_kw"), given("steps")) {
        (Some(_), Some(_)) => return Err(invalid(format!("{at}/steps"), "per_kw or steps, not both")),
        (None, None) => return Err(invalid(format!("{at}/per_kw"), "per_kw or steps is needed")),
        (Some(_), None) => CapacityCharge::PerKw(needed(co, "per_kw", at, 0.0, MAX_CHARGE)?),
        (None, Some(s)) => CapacityCharge::Steps(parse_steps(s, &format!("{at}/steps"))?),
    };
    let basis = co
        .get("basis")
        .and_then(Json::as_str)
        .and_then(Basis::parse)
        .ok_or_else(|| {
            invalid(
                format!("{at}/basis"),
                "top3_hours_month, top_quarter_hour_month or mean_12_monthly_peaks",
            )
        })?;
    let per = match given("per") {
        None => None,
        Some(p) => Some(
            p.as_str()
                .and_then(Per::parse)
                .filter(|p| *p != Per::Day)
                .ok_or_else(|| invalid(format!("{at}/per"), "month or year"))?,
        ),
    };
    Ok(CapacityFee {
        charge,
        basis,
        per,
        min_kw: number(co, "min_kw", at, 0.0, MAX_MIN_KW)?,
    })
}

/// A stepped capacity fee's steps: 1 to 20, each `{up_to_kw, amount}`, the
/// tops above 0 and each above the one before, the last null.
fn parse_steps(v: &Json, at: &str) -> Result<Vec<(Option<f64>, f64)>, ApiError> {
    let list = v
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= MAX_STEPS)
        .ok_or_else(|| invalid(at, "1 to 20 steps"))?;
    let mut out = Vec::with_capacity(list.len());
    let mut below = 0.0;
    for (i, s) in list.iter().enumerate() {
        let sat = format!("{at}/{i}");
        let so = object(s, &sat, &["up_to_kw", "amount"], "a step")?;
        let amount = needed(so, "amount", &sat, 0.0, MAX_CHARGE)?;
        let field = format!("{sat}/up_to_kw");
        let up_to = match (so.get("up_to_kw"), i + 1 == list.len()) {
            (Some(Json::Null), true) => None,
            (_, true) => return Err(invalid(field, "null: the last step has no top")),
            (top, false) => Some(
                top.and_then(Json::as_f64)
                    .filter(|k| k.is_finite() && *k > below && *k <= MAX_STEP_KW)
                    .ok_or_else(|| {
                        invalid(
                            field,
                            "kW above the step before's top (above 0 for the first), at most 100,000; null only for the last step",
                        )
                    })?,
            ),
        };
        below = up_to.unwrap_or(below);
        out.push((up_to, amount));
    }
    Ok(out)
}

fn parse_price(medium: &'static str, v: &Json, at: &str) -> Result<Price, ApiError> {
    let kind = v
        .get("kind")
        .and_then(Json::as_str)
        .ok_or_else(|| invalid(format!("{at}/kind"), "fixed, time_of_use, device or share"))?;
    let unit = |o: &Map<String, Json>, k: &str, at: &str| needed(o, k, at, -MAX_PRICE, MAX_PRICE);
    Ok(match kind {
        "fixed" => {
            let o = object(v, at, &["kind", "per_unit"], "a fixed price")?;
            Price::Fixed(unit(o, "per_unit", at)?)
        }
        "time_of_use" => {
            let o = object(
                v,
                at,
                &["kind", "bands", "holidays_as_weekend"],
                "a time-of-use price",
            )?;
            let bat = format!("{at}/bands");
            let list = o
                .get("bands")
                .and_then(Json::as_array)
                .filter(|l| !l.is_empty())
                .ok_or_else(|| invalid(&bat, "a list of bands is needed"))?;
            if list.len() > MAX_BANDS {
                return Err(invalid(bat, "at most 24 bands"));
            }
            let mut bands = Vec::with_capacity(list.len());
            for (i, b) in list.iter().enumerate() {
                let iat = format!("{bat}/{i}");
                let bo = object(b, &iat, &["days", "from", "to", "per_unit"], "a band")?;
                let days = bo
                    .get("days")
                    .and_then(Json::as_str)
                    .and_then(Days::parse)
                    .ok_or_else(|| invalid(format!("{iat}/days"), "weekdays, weekend or every_day"))?;
                let from = parse_clock(text(bo, "from", &iat)?, false).ok_or_else(|| {
                    invalid(format!("{iat}/from"), "a time on a quarter hour, 00:00 to 23:45")
                })?;
                let to = parse_clock(text(bo, "to", &iat)?, true).ok_or_else(|| {
                    invalid(format!("{iat}/to"), "a time on a quarter hour, 00:15 to 24:00")
                })?;
                if to == from {
                    return Err(invalid(format!("{iat}/to"), "another time than from"));
                }
                bands.push(Band {
                    days,
                    from,
                    to,
                    per_unit: unit(bo, "per_unit", &iat)?,
                });
            }
            check_bands(&bands, &bat)?;
            let holidays_as_weekend = match o.get("holidays_as_weekend") {
                None | Some(Json::Null) => false,
                Some(Json::Bool(b)) => *b,
                Some(_) => return Err(invalid(format!("{at}/holidays_as_weekend"), "true or false")),
            };
            Price::TimeOfUse {
                bands,
                holidays_as_weekend,
            }
        }
        "device" => {
            let o = object(
                v,
                at,
                &["kind", "device", "factor", "surcharge", "vat", "fallback"],
                "a device price",
            )?;
            let device = text(o, "device", at)?.to_owned();
            Price::Device {
                device,
                factor: number(o, "factor", at, -MAX_FACTOR, MAX_FACTOR)?.unwrap_or(1.0),
                surcharge: number(o, "surcharge", at, -MAX_PRICE, MAX_PRICE)?.unwrap_or(0.0),
                vat: number(o, "vat", at, 0.0, 100.0)?.unwrap_or(0.0),
                fallback: unit(o, "fallback", at)?,
            }
        }
        "share" => {
            if medium != EXPORT {
                return Err(invalid(
                    format!("{at}/kind"),
                    "a share of the import price is for electricity_export only",
                ));
            }
            let o = object(v, at, &["kind", "share"], "a share of the import price")?;
            Price::Share(needed(o, "share", at, 0.0, MAX_SHARE)?)
        }
        _ => {
            return Err(invalid(
                format!("{at}/kind"),
                "fixed, time_of_use, device or share",
            ));
        }
    })
}

/// Each of a weekday's and a weekend day's quarter hours in exactly one
/// band: else `invalid` at the band that puts one in a second band, or at
/// the bands for the first one left open.
fn check_bands(bands: &[Band], at: &str) -> Result<(), ApiError> {
    let name = |weekend: bool| if weekend { "a weekend day's" } else { "a weekday's" };
    let mut by: [[Option<usize>; QUARTERS]; 2] = [[None; QUARTERS]; 2];
    for (i, b) in bands.iter().enumerate() {
        for weekend in [false, true] {
            if !b.days.holds(weekend) {
                continue;
            }
            for q in b.quarters() {
                let slot = &mut by[usize::from(weekend)][q];
                if let Some(j) = *slot {
                    return Err(invalid(
                        format!("{at}/{i}"),
                        format!("{} {} is in band {j} too", name(weekend), clock(q)),
                    ));
                }
                *slot = Some(i);
            }
        }
    }
    for weekend in [false, true] {
        if let Some(q) = by[usize::from(weekend)].iter().position(Option::is_none) {
            return Err(invalid(
                at,
                format!("{} {} is in no band", name(weekend), clock(q)),
            ));
        }
    }
    Ok(())
}

/// The devices the device prices of `t` name.
pub fn devices_of(t: &Tariffs) -> Vec<String> {
    MEDIA
        .iter()
        .flat_map(|m| t.of(m))
        .filter_map(|x| match &x.price {
            Price::Device { device, .. } => Some(device.clone()),
            _ => None,
        })
        .collect()
}

/// `t` with each device price whose device `keep` refuses priced at its
/// fallback from now on, a fixed price (its day, standing charge and the
/// rest kept); none when no device price names such a device. So no tariff
/// names a device that is not there: one removed, or one a package or a
/// backup brings tariffs in without.
pub fn without_devices(t: &Tariffs, keep: impl Fn(&str) -> bool) -> Option<Tariffs> {
    let mut out = t.clone();
    let mut changed = false;
    for m in out.media.values_mut() {
        for tariff in &mut m.tariffs {
            if let Price::Device { device, fallback, .. } = &tariff.price
                && !keep(device)
            {
                tariff.price = Price::Fixed(*fallback);
                changed = true;
            }
        }
    }
    changed.then_some(out)
}

/// A device removed: each home whose own tariffs price by it has those
/// tariffs fixed at their fallback ([`without_devices`]), in `home.db` and
/// then the model, recorded as one `tariffs.changed` the core made in that
/// home (no person). Under the tariffs' guard ([`WRITING`]) from reading
/// them to the model holding what was written, in a task of its own: a
/// `PUT` or a `PATCH /system` in flight ends first, and what it wrote is
/// fixed after it, so the model and `home.db` never disagree and no tariff
/// names a device that is not there. Without a runtime, at once.
pub fn device_gone(core: &Arc<Core>, device: &str) {
    let (core, device) = (core.clone(), device.to_owned());
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        let changed = gone_from(&lock(&core.model), &device);
        if changed.is_empty() {
            return;
        }
        {
            let mut m = lock(&core.model);
            for (home, t) in &changed {
                m.tariffs.set(home, Some(t.clone()));
            }
        }
        core.db.post(move |dbs| write_gone(dbs, &changed));
        core.bus.send(crate::events::Topic::System, Json::Null);
        return;
    };
    rt.spawn(async move {
        let _writing = WRITING.lock().await;
        let changed = gone_from(&lock(&core.model), &device);
        if changed.is_empty() {
            return;
        }
        let list = changed.clone();
        let before = super::days::tariffs_now(&lock(&core.model));
        if let Err(e) = core
            .db
            .call(move |dbs| {
                write_gone(dbs, &list);
                Ok(())
            })
            .await
        {
            tracing::warn!("the tariffs whose price device {device} is gone were not written: {e}");
        }
        {
            let mut m = lock(&core.model);
            for (home, t) in changed {
                m.tariffs.set(&home, Some(t));
            }
        }
        core.bus.send(crate::events::Topic::System, Json::Null);
        // The days they price otherwise are made again (energy/days.rs).
        super::days::tariffs_changed(&core, before).await;
    });
}

/// The homes whose own tariffs price by `device`, each with its tariffs
/// fixed at their fallback.
fn gone_from(m: &Model, device: &str) -> Vec<(String, Tariffs)> {
    m.tariffs
        .naming(device)
        .into_iter()
        .filter_map(|(home, t)| without_devices(&t, |d| d != device).map(|t| (home, t)))
        .collect()
}

/// Writes [`gone_from`]'s tariffs, each home's in a transaction of its own
/// recorded as the core's change in that home.
fn write_gone(dbs: &mut crate::db::Dbs, changed: &[(String, Tariffs)]) {
    for (home, t) in changed {
        let r = crate::changes::as_core_in(home, || {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            write_recorded(&tx, home, None, Some(t))?;
            tx.commit().map_err(|e| e.to_string())
        });
        if let Err(e) = r {
            tracing::warn!("the tariffs of {home}, whose price device is gone, were not written: {e}");
        }
    }
}

/// Each device price's device is a device of the installation, of any of
/// its homes, with `electricity_price` on its part `now`: prices are the
/// grid's, so the default and a building's flats read the device where it
/// is. A device the home's stored tariffs already name (`stored`) is taken
/// whatever its module announces now, so a `PUT` of what `GET` gave always
/// validates.
pub fn check_devices(m: &Model, stored: &[String], t: &Tariffs) -> Result<(), ApiError> {
    for medium in MEDIA {
        for (i, tariff) in t.of(medium).iter().enumerate() {
            if let Price::Device { device, .. } = &tariff.price
                && !m.devices.get(device).is_some_and(|d| {
                    stored.contains(device) || d.part_capability(super::PRICE.1, super::PRICE.0).is_some()
                })
            {
                return Err(invalid(
                    format!("/media/{medium}/tariffs/{i}/price/device"),
                    "a device that gives the electricity price (electricity_price on its part now)",
                ));
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ storage

/// A home's tariffs as one version, read from `home.db`: none while it has
/// none of its own.
pub fn snap(conn: &Connection, home: &str) -> Option<Json> {
    snap_in(conn, "main", home)
}

/// [`snap`] of the database `db` of the connection (`main`, or a backup's
/// copy attached as `bk`).
pub fn snap_in(conn: &Connection, db: &'static str, home: &str) -> Option<Json> {
    let doc: String = conn
        .query_row(
            &format!("SELECT doc FROM {db}.tariff_home WHERE home = ?1"),
            [home],
            |r| r.get(0),
        )
        .ok()?;
    let head: Json = serde_json::from_str(&doc).ok()?;
    let mut media = Map::new();
    let mut st = conn
        .prepare_cached(&format!(
            "SELECT medium, valid_from, doc FROM {db}.tariff WHERE home = ?1 ORDER BY medium, valid_from"
        ))
        .ok()?;
    let rows = st
        .query_map([home], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .ok()?;
    for (medium, day, doc) in rows.flatten() {
        let Ok(mut t) = serde_json::from_str::<Json>(&doc) else {
            continue;
        };
        if let Some(o) = t.as_object_mut() {
            o.remove("format");
            o.insert(
                "valid_from".into(),
                if day.is_empty() { Json::Null } else { json!(day) },
            );
        }
        let entry = media.entry(medium).or_insert_with(|| json!({ "tariffs": [] }));
        if let Some(list) = entry["tariffs"].as_array_mut() {
            list.push(t);
        }
    }
    for (medium, day) in head["billing_days"].as_object().into_iter().flatten() {
        media
            .entry(medium.clone())
            .or_insert_with(|| json!({ "tariffs": [] }))["billing_day"] = day.clone();
    }
    Some(json!({ "format": FORMAT, "currency": head["currency"], "media": media }))
}

/// [`write`] recorded as one `tariffs.changed` by `by` (none: the person
/// of the request, or no one for a change the core makes), inside a
/// transaction the caller holds.
pub fn write_recorded(
    conn: &Connection,
    home: &str,
    by: Option<&str>,
    t: Option<&Tariffs>,
) -> Result<(), String> {
    let before = snap(conn, home);
    write(conn, home, t)?;
    crate::changes::record(conn, by, "tariffs.changed", home, before)
}

/// Replaces a home's tariffs in `home.db` whole; none takes them away.
pub fn write(conn: &Connection, home: &str, t: Option<&Tariffs>) -> Result<(), String> {
    let e = |e: rusqlite::Error| e.to_string();
    conn.execute("DELETE FROM tariff WHERE home = ?1", [home])
        .map_err(e)?;
    conn.execute("DELETE FROM tariff_home WHERE home = ?1", [home])
        .map_err(e)?;
    let Some(t) = t else { return Ok(()) };
    let days: Map<String, Json> = t
        .media
        .iter()
        .filter_map(|(m, x)| x.billing_day.map(|d| ((*m).to_owned(), json!(d))))
        .collect();
    let head = json!({ "format": FORMAT, "currency": t.currency, "billing_days": days });
    conn.execute(
        "INSERT INTO tariff_home (home, doc) VALUES (?1, ?2)",
        params![home, head.to_string()],
    )
    .map_err(e)?;
    for (medium, x) in &t.media {
        for tariff in &x.tariffs {
            let mut doc = tariff.json(false);
            doc["format"] = json!(FORMAT);
            conn.execute(
                "INSERT INTO tariff (home, medium, valid_from, doc) VALUES (?1, ?2, ?3, ?4)",
                params![
                    home,
                    medium,
                    tariff.valid_from.map(date).unwrap_or_default(),
                    doc.to_string()
                ],
            )
            .map_err(e)?;
        }
    }
    Ok(())
}

/// Every home's tariffs, read from `home.db` at start. A home whose rows do
/// not read as tariffs is passed over, with a warning.
pub fn load(conn: &Connection) -> Result<Store, String> {
    let homes: Vec<String> = {
        let mut st = conn
            .prepare("SELECT home FROM tariff_home ORDER BY home")
            .map_err(|e| e.to_string())?;
        st.query_map([], |r| r.get(0))
            .map_err(|e| e.to_string())?
            .flatten()
            .collect()
    };
    let mut store = Store::default();
    for home in homes {
        match snap(conn, &home).map(|v| parse(&v, true)) {
            Some(Ok(t)) => store.set(&home, Some(t)),
            Some(Err(err)) => tracing::warn!(
                "the tariffs of {home} do not read ({}: {}), and are passed over",
                err.field.unwrap_or_default(),
                err.message
            ),
            None => {}
        }
    }
    Ok(store)
}

/// At start: a `home.db` that keeps the electricity price and daily charge
/// in `meta` (`energy`: `<price>,<currency>`; `energy_daily`) gets them as
/// tariffs from the start, when it has none, priced as before: a home with
/// a device that gives the electricity price in that currency (the first by
/// id, as `GET /energy` picked it) a device tariff by it (its price as it
/// gives it, the old price its fallback), any other a fixed one, each with
/// the old daily charge. The first home's are the default; another home
/// gets its own where they are not the same. The two keys go, in one
/// transaction. `state` is `state.db`, where a device's currency is kept;
/// without it (a backup's copy) every currency is the one a device says
/// with none, EUR.
pub fn fold_meta(conn: &Connection, state: Option<&Connection>) -> Result<(), String> {
    let e = |e: rusqlite::Error| e.to_string();
    let get = |k: &str| -> Option<String> {
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [k], |r| r.get(0))
            .ok()
    };
    let (energy, daily) = (get("energy"), get("energy_daily"));
    if energy.is_none() && daily.is_none() {
        return Ok(());
    }
    let tx = conn.unchecked_transaction().map_err(e)?;
    let none: bool = tx
        .query_row(
            "SELECT NOT EXISTS (SELECT 1 FROM tariff) AND NOT EXISTS (SELECT 1 FROM tariff_home)",
            [],
            |r| r.get(0),
        )
        .map_err(e)?;
    let price = energy
        .as_deref()
        .and_then(|v| v.split_once(','))
        .and_then(|(p, c)| Some((p.parse::<f64>().ok()?, c.to_owned())))
        .filter(|(p, c)| p.is_finite() && p.abs() <= MAX_PRICE && currency(c));
    if none && let Some((p, c)) = price {
        let standing = daily
            .and_then(|d| d.parse::<f64>().ok())
            .filter(|d| d.is_finite() && *d > 0.0 && *d <= MAX_CHARGE)
            .map(|amount| Standing {
                amount,
                per: Per::Day,
            });
        let priced = |home: &str| -> Result<Tariffs, String> {
            let price = match price_device_of(&tx, state, home, &c)? {
                Some(device) => Price::Device {
                    device,
                    factor: 1.0,
                    surcharge: 0.0,
                    vat: 0.0,
                    fallback: p,
                },
                None => Price::Fixed(p),
            };
            Ok(Tariffs {
                currency: c.clone(),
                media: [(
                    ELECTRICITY,
                    Medium {
                        billing_day: None,
                        tariffs: vec![Tariff {
                            valid_from: None,
                            price,
                            standing,
                            capacity_fee: None,
                            calorific_value: None,
                        }],
                    },
                )]
                .into(),
            })
        };
        let first = priced(FIRST_HOME)?;
        write(&tx, FIRST_HOME, Some(&first))?;
        let homes: Vec<String> = tx
            .prepare("SELECT id FROM place WHERE type = 'home' AND parent IS NULL AND id != ?1 ORDER BY id")
            .map_err(e)?
            .query_map([FIRST_HOME], |r| r.get(0))
            .map_err(e)?
            .flatten()
            .collect();
        for home in homes {
            let t = priced(&home)?;
            if t != first {
                write(&tx, &home, Some(&t))?;
            }
        }
    } else if energy.is_some() && price.is_none() {
        tracing::warn!("home.db's energy price in meta does not read, and is dropped");
    }
    tx.execute("DELETE FROM meta WHERE key IN ('energy', 'energy_daily')", [])
        .map_err(e)?;
    tx.commit().map_err(e)
}

/// The device of a home that gave its electricity price before tariffs:
/// of its devices with `electricity_price` on their part `now` and a price
/// there, by id, the first whose prices are in `currency` (its part
/// `now`'s `currency` in `state.db`, EUR when it says none).
fn price_device_of(
    conn: &Connection,
    state: Option<&Connection>,
    home: &str,
    currency: &str,
) -> Result<Option<String>, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let devices: Vec<(String, String)> = conn
        .prepare("SELECT id, info FROM device WHERE home = ?1 ORDER BY id")
        .map_err(e)?
        .query_map([home], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(e)?
        .flatten()
        .collect();
    let value = |device: &str, value: &str| -> Option<i64> {
        conn.query_row(
            "SELECT id FROM value WHERE device = ?1 AND part = ?2 AND capability = ?3 AND value = ?4",
            params![device, super::PRICE.1, super::PRICE.0, value],
            |r| r.get(0),
        )
        .ok()
    };
    let last = |v: i64| -> Option<String> {
        state?
            .query_row("SELECT data FROM last WHERE value_id = ?1", [v], |r| {
                r.get::<_, Option<String>>(0)
            })
            .ok()
            .flatten()
    };
    for (id, info) in devices {
        let gives = serde_json::from_str::<homesm_protocol::Device>(&info).is_ok_and(|d| {
            d.parts.iter().any(|x| {
                x.part == super::PRICE.1 && x.capabilities.iter().any(|k| k.capability == super::PRICE.0)
            })
        });
        if !gives || value(&id, super::PRICE.2).is_none() {
            continue;
        }
        let said = value(&id, "currency")
            .and_then(last)
            .and_then(|d| match serde_json::from_str::<homesm_base::Data>(&d) {
                Ok(homesm_base::Data::Text(c)) if !c.is_empty() => Some(c),
                _ => None,
            })
            .unwrap_or_else(|| super::PRICE_CURRENCY.to_owned());
        if said.eq_ignore_ascii_case(currency) {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

// ------------------------------------------------------------------ evaluation

/// The price of a quarter hour of a time-of-use tariff: the band of its
/// local time on a weekday or a weekend day, a public holiday taking the
/// weekend's when the tariff says so.
fn band_price(
    bands: &[Band],
    holidays_as_weekend: bool,
    holidays: &BTreeSet<i64>,
    tz: &TimeZone,
    t: i64,
) -> f64 {
    let local = t + tz.offset_at(t) * 1000;
    let day = local.div_euclid(DAY);
    let q = usize::try_from(local.rem_euclid(DAY) / QUARTER)
        .unwrap_or(0)
        .min(QUARTERS - 1);
    let wd = weekday(day);
    let weekend = wd == 0 || wd == 6 || (holidays_as_weekend && holidays.contains(&day));
    bands
        .iter()
        .find(|b| b.days.holds(weekend) && b.covers(q))
        .map_or(0.0, |b| b.per_unit)
}

/// The mean of a time-of-use tariff's bands over the four quarter hours of
/// the hour that starts at `hour` (UTC).
pub fn hour_price(
    bands: &[Band],
    holidays_as_weekend: bool,
    holidays: &BTreeSet<i64>,
    tz: &TimeZone,
    hour: i64,
) -> f64 {
    (0..4)
        .map(|i| band_price(bands, holidays_as_weekend, holidays, tz, hour + i * QUARTER))
        .sum::<f64>()
        / 4.0
}

/// What `GET /energy` prices a home's electricity by: its tariffs (its own
/// or the default), its time zone, the public holidays of its holiday area
/// around the period, and the hourly prices of the devices its device
/// tariffs name.
#[derive(Debug, Clone)]
pub struct Pricing {
    pub currency: String,
    tz: TimeZone,
    list: Vec<Tariff>,
    /// The electricity billing day, which a month's standing charge is
    /// spread over the cycles of; none: the calendar month.
    billing_day: Option<u32>,
    holidays: BTreeSet<i64>,
    /// By device: its hourly prices; none for one not used (gone from the
    /// home, or in another currency than the home's).
    devices: BTreeMap<String, Option<super::Hourly>>,
    /// The first device tariff's device refused for its currency.
    pub refused: Option<Json>,
}

impl Pricing {
    /// The electricity tariffs of `t`; none when it has none.
    pub fn new(t: &Tariffs, tz: TimeZone) -> Option<Pricing> {
        Pricing::of(t, ELECTRICITY, tz)
    }

    /// The tariffs of a medium of `t` (gas, water, the export's), priced
    /// as electricity's are; none when it has none.
    pub fn of(t: &Tariffs, medium: &str, tz: TimeZone) -> Option<Pricing> {
        let list = t.of(medium).to_vec();
        (!list.is_empty()).then(|| Pricing {
            currency: t.currency.clone(),
            tz,
            list,
            billing_day: t.media.get(ELECTRICITY).and_then(|m| m.billing_day),
            holidays: BTreeSet::new(),
            devices: BTreeMap::new(),
            refused: None,
        })
    }

    /// The local days of the midnights `starts`.
    pub fn local_days(&self, starts: &[i64]) -> Vec<i64> {
        starts.iter().map(|s| self.tz.local_day(*s)).collect()
    }

    /// The tariffs in force on any of `days`, by their place in the list.
    fn used(&self, days: &[i64]) -> BTreeSet<usize> {
        days.iter().filter_map(|d| in_force(&self.list, *d)).collect()
    }

    /// The devices the device tariffs in force on `days` name, each once,
    /// in the order of the tariffs.
    pub fn devices_named(&self, days: &[i64]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for k in self.used(days) {
            if let Price::Device { device, .. } = &self.list[k].price
                && !out.contains(device)
            {
                out.push(device.clone());
            }
        }
        out
    }

    /// Whether a time-of-use tariff in force on `days` takes public
    /// holidays as weekend days.
    pub fn needs_holidays(&self, days: &[i64]) -> bool {
        self.used(days).into_iter().any(|k| {
            matches!(
                self.list[k].price,
                Price::TimeOfUse {
                    holidays_as_weekend: true,
                    ..
                }
            )
        })
    }

    /// The public holidays (local days) of the home's holiday area.
    pub fn set_holidays(&mut self, days: BTreeSet<i64>) {
        self.holidays = days;
    }

    /// A device's hourly prices, or none for a device not used.
    pub(super) fn set_device(&mut self, device: String, hourly: Option<super::Hourly>) {
        self.devices.insert(device, hourly);
    }

    /// The price of the hour that starts at `hour` (UTC), and whether it is
    /// a device tariff's fallback; none before the first tariff.
    pub fn at(&self, hour: i64) -> Option<(f64, bool)> {
        let k = in_force(&self.list, self.tz.local_day(hour))?;
        Some(match &self.list[k].price {
            Price::Fixed(p) => (*p, false),
            Price::TimeOfUse {
                bands,
                holidays_as_weekend,
            } => (
                hour_price(bands, *holidays_as_weekend, &self.holidays, &self.tz, hour),
                false,
            ),
            Price::Device {
                device,
                factor,
                surcharge,
                vat,
                fallback,
            } => match self
                .devices
                .get(device)
                .and_then(Option::as_ref)
                .and_then(|h| h.at(hour))
            {
                Some(x) => ((x * factor + surcharge) * (1.0 + vat / 100.0), false),
                None => (*fallback, true),
            },
            // Not an import price (the check refuses it there).
            Price::Share(_) => return None,
        })
    }

    /// `price`: how the hours of `days` were priced, the kind of the
    /// tariffs in force on them, `mixed` for more than one; a device tariff
    /// whose device is not used (refused for its currency) prices at its
    /// fallback, `fixed`. None with none in force.
    pub fn kind(&self, days: &[i64]) -> Option<&'static str> {
        let kinds: BTreeSet<&'static str> = self
            .used(days)
            .into_iter()
            .map(|k| match &self.list[k].price {
                Price::Device { device, .. } if matches!(self.devices.get(device), Some(None)) => "fixed",
                p => p.answer_kind(),
            })
            .collect();
        match kinds.len() {
            0 => None,
            1 => kinds.into_iter().next(),
            _ => Some("mixed"),
        }
    }

    /// Whether a device tariff was in force on any of `days`.
    pub fn has_device(&self, days: &[i64]) -> bool {
        !self.devices_named(days).is_empty()
    }

    /// The device of the newest device tariff in force on `days`.
    pub fn price_device(&self, days: &[i64]) -> Option<&str> {
        self.used(days)
            .into_iter()
            .rev()
            .find_map(|k| match &self.list[k].price {
                Price::Device { device, .. } => Some(device.as_str()),
                _ => None,
            })
    }

    /// The standing charges of `days` and how many had one; none when no
    /// electricity tariff has one.
    pub fn standing(&self, days: &[i64]) -> Option<(f64, usize)> {
        standing_charges(&self.list, days, self.billing_day)
    }

    /// Export: the price of the hour at `hour` (UTC) that returned energy is
    /// credited at, by the tariff in force that local day: its own price
    /// (`fixed`, `time_of_use`, `device` through its formula, at its
    /// fallback for an hour its device gave none), or for a `share` that
    /// share of the hour's import price, `import`; none before the first
    /// tariff, and for a share in an hour with no import price.
    pub fn export_at(&self, hour: i64, import: impl FnOnce() -> Option<f64>) -> Option<f64> {
        let k = in_force(&self.list, self.tz.local_day(hour))?;
        match self.list.get(k)?.price {
            Price::Share(s) => import().map(|p| p * s),
            _ => self.at(hour).map(|(p, _)| p),
        }
    }

    /// Gas: the calorific value (kWh/m³) of the tariff in force on the
    /// local day the hour at `hour` starts in; none when that tariff has
    /// none, whatever the one before it had.
    pub fn calorific_value(&self, hour: i64) -> Option<f64> {
        in_force(&self.list, self.tz.local_day(hour))
            .and_then(|k| self.list.get(k))
            .and_then(|t| t.calorific_value)
    }

    /// The prices of the four quarter hours of the hour that starts at
    /// `hour`, by the tariff in force in the hour (quarters.rs): a
    /// time-of-use tariff's band in each, by its own local time; a device
    /// tariff's mean price now of its device in each (`means`, by device;
    /// none for a quarter hour it gave none) through its formula. None for
    /// a fixed price, a device tariff whose device is not used, and before
    /// the first tariff: those price the hour as a whole.
    pub(super) fn quarter_prices<'a>(
        &self,
        hour: i64,
        means: impl Fn(&str) -> Option<&'a [Option<f64>; 4]>,
    ) -> Option<[Option<f64>; 4]> {
        let k = in_force(&self.list, self.tz.local_day(hour))?;
        match &self.list[k].price {
            Price::TimeOfUse {
                bands,
                holidays_as_weekend,
            } => Some(std::array::from_fn(|i| {
                Some(band_price(
                    bands,
                    *holidays_as_weekend,
                    &self.holidays,
                    &self.tz,
                    hour + i as i64 * QUARTER,
                ))
            })),
            Price::Device {
                device,
                factor,
                surcharge,
                vat,
                ..
            } if !matches!(self.devices.get(device), Some(None)) => {
                means(device).map(|m| m.map(|x| x.map(|x| (x * factor + surcharge) * (1.0 + vat / 100.0))))
            }
            _ => None,
        }
    }
}

/// The public holidays of a home's holiday area from one local day to
/// another (whole days off there); none without an area.
pub fn holidays_of(core: &Core, home: &str, zone: &str, from: i64, to: i64) -> BTreeSet<i64> {
    let Some(area) = core.holidays.area_of(home, None, zone) else {
        return BTreeSet::new();
    };
    let Some(doc) = core.holidays.store.country(area.country()) else {
        return BTreeSet::new();
    };
    homesm_holidays::days_between(&doc, &area, from, to)
        .into_iter()
        .filter(|d| d.off && d.part.is_none())
        .map(|d| d.date)
        .collect()
}

// ------------------------------------------------------------------ GET and PATCH /system

/// `GET /system`'s `energy`: the home's currency, and while its electricity
/// tariff in force today is fixed, its price and its standing charge's share
/// of today. None while the home has no tariffs.
pub fn summary(m: &Model, home: &str, now: i64) -> Option<Json> {
    let (t, _) = m.tariffs.of(home)?;
    let mut v = json!({ "currency": t.currency });
    if let Some((p, daily)) = today_fixed(&t, m.tz_of(home), now) {
        v["price_per_kwh"] = json!(p);
        if let Some(d) = daily {
            v["daily_charge"] = json!((d * 1e6).round() / 1e6);
        }
    }
    Some(v)
}

/// The price the simple form shows and sets of the electricity tariff in
/// force today: a fixed tariff's price, a device tariff's fallback (the
/// home's price beside its price device), none for a time-of-use one; with
/// its standing charge's share of today when it has one above 0.
fn today_fixed(t: &Tariffs, tz: &TimeZone, now: i64) -> Option<(f64, Option<f64>)> {
    let list = t.of(ELECTRICITY);
    let today = tz.local_day(now);
    let k = in_force(list, today)?;
    match list[k].price {
        Price::Fixed(p) | Price::Device { fallback: p, .. } => Some((
            p,
            list[k]
                .standing
                .map(|s| day_share(&s, today, t.media.get(ELECTRICITY).and_then(|m| m.billing_day)))
                .filter(|d| *d > 0.0),
        )),
        _ => None,
    }
}

/// `PATCH /system`'s simple form for a home: its tariffs with the
/// electricity tariff in force today set, in place: a fixed tariff's price
/// or a device tariff's fallback, with a daily standing charge (`daily`
/// left out: as it was; 0: none), and the home's currency; none when the
/// body is what `GET /system` shows. `409` while today's tariff is by time
/// of use.
pub fn simple_form(
    m: &Model,
    home: &str,
    now: i64,
    price: f64,
    cur: &str,
    daily: Option<f64>,
) -> Result<Option<Tariffs>, ApiError> {
    let tz = m.tz_of(home);
    let today = tz.local_day(now);
    let current = m.tariffs.of(home).map(|(t, _)| (*t).clone());
    let shown = current.as_ref().and_then(|t| today_fixed(t, tz, now));
    if current.as_ref().is_some_and(|t| t.currency == cur)
        && let Some((p, shown_daily)) = shown
        && p == price
        && same_daily(daily, shown_daily)
    {
        return Ok(None);
    }
    let mut t = current.unwrap_or_else(|| Tariffs {
        currency: cur.to_owned(),
        media: BTreeMap::new(),
    });
    let list = &mut t.media.entry(ELECTRICITY).or_default().tariffs;
    match in_force(list, today) {
        Some(k) => {
            let tariff = &mut list[k];
            match &mut tariff.price {
                Price::Fixed(p) => *p = price,
                // The home's price beside its price device: the hours the
                // device gives none.
                Price::Device { fallback, .. } => *fallback = price,
                _ => {
                    return Err(ApiError::conflict(
                        "today's electricity tariff is by time of use: set it in Energy › Tariffs",
                    ));
                }
            }
            match daily {
                None => {}
                Some(d) if shown.is_some_and(|(_, s)| same_daily(Some(d), s)) => {}
                Some(d) if d > 0.0 => {
                    tariff.standing = Some(Standing {
                        amount: d,
                        per: Per::Day,
                    })
                }
                Some(_) => tariff.standing = None,
            }
        }
        None => list.insert(
            0,
            Tariff {
                valid_from: None,
                price: Price::Fixed(price),
                standing: daily.filter(|d| *d > 0.0).map(|amount| Standing {
                    amount,
                    per: Per::Day,
                }),
                capacity_fee: None,
                calorific_value: None,
            },
        ),
    }
    t.currency = cur.to_owned();
    Ok(Some(t))
}

/// Whether a `daily_charge` of `PATCH /system` is today's share shown:
/// left out it is; 0 is none; else the same to the fourth decimal.
fn same_daily(daily: Option<f64>, shown: Option<f64>) -> bool {
    match daily {
        None => true,
        Some(d) => (d - shown.unwrap_or(0.0)).abs() <= SAME_DAILY,
    }
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route(
            "/energy/tariffs",
            get(get_tariffs).put(put_tariffs).delete(delete_tariffs),
        )
        .route("/energy/tariffs/presets", get(presets))
}

/// `EnergyTariffs` of a home.
pub fn answer(m: &Model, home: &str) -> Json {
    match m.tariffs.of(home) {
        Some((t, own)) => json!({ "currency": t.currency, "own": own, "media": t.media_json() }),
        None => json!({ "own": false, "media": {} }),
    }
}

/// Whether a person may see the home's energy: with a right to the home, or
/// a guest whose rooms hold a device `GET /energy` counts for them.
fn sees_energy(m: &Model, p: &Principal) -> bool {
    p.is_admin() || p.rights.home >= Right::See || super::gather(m, p, None).counted.iter().any(|c| c.visible)
}

fn need_configure(p: &Principal) -> Result<(), ApiError> {
    if p.is_admin() || p.rights.home >= Right::Configure {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "only someone who may configure the home sets its tariffs",
        ))
    }
}

async fn get_tariffs(State(core): St, Auth(p): Auth) -> R {
    let m = lock(&core.model);
    if !sees_energy(&m, &p) {
        return Err(ApiError::forbidden("you may not see this home's energy"));
    }
    ok(answer(&m, &p.home))
}

/// One write of tariffs at a time, from reading what they are to the model
/// holding what was written: `PUT` and `DELETE /energy/tariffs` and `PATCH
/// /system`'s simple form, so none writes over another's with a copy read
/// before it.
pub static WRITING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Writes a home's tariffs (none: back to the default), recorded as one
/// `tariffs.changed`, and puts them in the model; under [`WRITING`].
pub async fn save(core: &Arc<Core>, home: &str, by: &str, t: Option<Tariffs>) -> Result<(), ApiError> {
    let before = super::days::tariffs_now(&lock(&core.model));
    let (h, b, t2) = (home.to_owned(), by.to_owned(), t.clone());
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            write_recorded(&tx, &h, Some(&b), t2.as_ref())?;
            tx.commit().map_err(|e| e.to_string())
        })
        .await?;
    lock(&core.model).tariffs.set(home, t);
    core.bus.send(crate::events::Topic::System, Json::Null);
    // The days they price otherwise are made again (energy/days.rs); a
    // billing day moved spreads a month's standing charge over other days.
    let moved = before.iter().find(|(h, _)| h == home).is_some_and(|(_, b)| {
        billing_moved(
            b.as_deref(),
            lock(&core.model).tariffs.of(home).map(|x| x.0).as_deref(),
        )
    });
    super::days::tariffs_changed(core, before).await;
    if moved {
        super::days::redo(core, home, i64::MIN).await;
    }
    Ok(())
}

/// Whether a home's electricity billing day moved while a month's standing
/// charge, spread over its cycles, is in its tariffs before or after.
fn billing_moved(before: Option<&Tariffs>, after: Option<&Tariffs>) -> bool {
    let day = |t: Option<&Tariffs>| {
        t.and_then(|t| t.media.get(ELECTRICITY))
            .and_then(|m| m.billing_day)
    };
    let monthly = |t: Option<&Tariffs>| {
        t.is_some_and(|t| {
            [ELECTRICITY, "electricity_export"].iter().any(|m| {
                t.of(m)
                    .iter()
                    .any(|x| x.standing.is_some_and(|s| s.per == Per::Month))
            })
        })
    };
    day(before) != day(after) && (monthly(before) || monthly(after))
}

/// The first local day a home's tariffs price by its public holidays: the
/// first day an electricity tariff by time of use that takes them as
/// weekend days is in force (import or export); none when none does.
pub(crate) fn holidays_priced_from(t: &Tariffs) -> Option<i64> {
    [ELECTRICITY, "electricity_export"]
        .iter()
        .flat_map(|m| t.of(m))
        .filter(|x| {
            matches!(
                x.price,
                Price::TimeOfUse {
                    holidays_as_weekend: true,
                    ..
                }
            )
        })
        .map(|x| x.valid_from.unwrap_or(i64::MIN))
        .min()
}

/// After a home's holiday area changed (the holidays hold it): its energy
/// days priced by public holidays are made again, from the first
/// (energy/days.rs).
pub(crate) async fn holidays_changed(core: &Core, home: &str) {
    let from = lock(&core.model)
        .tariffs
        .of(home)
        .and_then(|(t, _)| holidays_priced_from(&t));
    if let Some(day) = from {
        super::days::redo(core, home, day).await;
    }
}

async fn put_tariffs(State(core): St, Auth(p): Auth, crate::api::Body(body): crate::api::Body<Json>) -> R {
    need_configure(&p)?;
    let t = parse(&body, false)?;
    let _writing = WRITING.lock().await;
    {
        let m = lock(&core.model);
        let stored = m
            .tariffs
            .of(&p.home)
            .map(|(s, _)| devices_of(&s))
            .unwrap_or_default();
        check_devices(&m, &stored, &t)?;
    }
    save(&core, &p.home, &p.person, Some(t)).await?;
    ok(answer(&lock(&core.model), &p.home))
}

async fn delete_tariffs(State(core): St, Auth(p): Auth) -> R {
    need_configure(&p)?;
    if p.home == FIRST_HOME {
        return Err(ApiError::conflict(
            "the first home's tariffs are the installation's default: they are changed, not taken away",
        ));
    }
    let _writing = WRITING.lock().await;
    if lock(&core.model).tariffs.own(&p.home) {
        save(&core, &p.home, &p.person, None).await?;
    }
    ok(answer(&lock(&core.model), &p.home))
}

// ------------------------------------------------------------------ presets

/// The sources of the presets' figures, read on [`AS_OF`].
const TEDB: &str = "https://ec.europa.eu/taxation_customs/tedb/";
const ESTV: &str = "https://www.estv.admin.ch/estv/de/home/mehrwertsteuer/mwst-steuersaetze.html";
const SKATTEETATEN: &str = "https://www.skatteetaten.no/satser/merverdiavgift/";
const NETWORK: &str = "https://ec.europa.eu/eurostat/databrowser/view/nrg_pc_204_c/default/table";
const TAXES: &str = "https://ec.europa.eu/eurostat/databrowser/view/nrg_pc_204/default/table";
const ELCOM: &str = "https://www.admin.ch/de/newnsb/8nuE_fvwnfqCu8OHNOwKu";
const AS_OF: &str = "2026-11-28";

/// One preset: zone, country, currency, VAT %, its source, and the
/// surcharge's parts (network, taxes besides VAT), each `(per kWh, period,
/// source)`; none where no published average carries a price per kWh.
type Preset = (
    &'static str,
    &'static str,
    &'static str,
    f64,
    &'static str,
    Option<[(f64, &'static str, &'static str); 2]>,
);

/// The zones of the online module's electricity prices (docs/modules/online.md,
/// "Electricity prices"), with their figures and sources (api.md,
/// "Tariffs", has the same table).
pub const PRESETS: [Preset; 15] = [
    (
        "AT",
        "AT",
        "EUR",
        20.0,
        TEDB,
        Some([(0.0959, "2025", NETWORK), (0.0236, "2026-H1", TAXES)]),
    ),
    (
        "BE",
        "BE",
        "EUR",
        6.0,
        TEDB,
        Some([(0.1196, "2025", NETWORK), (0.0592, "2026-H1", TAXES)]),
    ),
    (
        "CH",
        "CH",
        "CHF",
        8.1,
        ESTV,
        Some([(0.124, "2026", ELCOM), (0.033, "2026", ELCOM)]),
    ),
    (
        "CZ",
        "CZ",
        "CZK",
        21.0,
        TEDB,
        Some([(2.3103, "2025", NETWORK), (0.1039, "2026-H1", TAXES)]),
    ),
    (
        "DE-LU",
        "DE",
        "EUR",
        19.0,
        TEDB,
        Some([(0.113, "2025", NETWORK), (0.0653, "2026-H1", TAXES)]),
    ),
    (
        "DK1",
        "DK",
        "DKK",
        25.0,
        TEDB,
        Some([(0.5898, "2025", NETWORK), (0.008, "2026-H1", TAXES)]),
    ),
    (
        "DK2",
        "DK",
        "DKK",
        25.0,
        TEDB,
        Some([(0.5898, "2025", NETWORK), (0.008, "2026-H1", TAXES)]),
    ),
    (
        "FR",
        "FR",
        "EUR",
        20.0,
        TEDB,
        Some([(0.0759, "2025", NETWORK), (0.0363, "2026-H1", TAXES)]),
    ),
    (
        "HU",
        "HU",
        "HUF",
        27.0,
        TEDB,
        Some([(23.3154, "2025", NETWORK), (0.0, "2026-H1", TAXES)]),
    ),
    (
        "IT-North",
        "IT",
        "EUR",
        10.0,
        TEDB,
        Some([(0.0444, "2025", NETWORK), (0.0495, "2026-H1", TAXES)]),
    ),
    ("NL", "NL", "EUR", 21.0, TEDB, None),
    ("NO2", "NO", "NOK", 25.0, SKATTEETATEN, None),
    ("PL", "PL", "PLN", 23.0, TEDB, None),
    (
        "SE4",
        "SE",
        "SEK",
        25.0,
        TEDB,
        Some([(1.1773, "2025", NETWORK), (0.36, "2026-H1", TAXES)]),
    ),
    (
        "SI",
        "SI",
        "EUR",
        22.0,
        TEDB,
        Some([(0.042, "2025", NETWORK), (0.0111, "2026-H1", TAXES)]),
    ),
];

/// The presets as the API gives them (`EnergyTariffPreset`).
pub fn presets_json() -> Json {
    PRESETS
        .iter()
        .map(|(zone, country, cur, vat, source, parts)| {
            let components: Vec<Json> = parts
                .iter()
                .flatten()
                .zip(["network", "taxes"])
                .map(|((x, period, src), name)| json!({ "name": name, "per_kwh": x, "period": period, "source": src }))
                .collect();
            // The sum to the fourth decimal, as the parts are given.
            let surcharge = parts.map(|p| ((p[0].0 + p[1].0) * 1e4).round() / 1e4);
            json!({
                "zone": zone, "country": country, "currency": cur, "vat": vat, "surcharge": surcharge,
                "components": components, "as_of": AS_OF, "source": source,
            })
        })
        .collect()
}

async fn presets(Auth(_): Auth) -> R {
    ok(presets_json())
}

/// One electricity tariff from the start at `price`, with a daily standing
/// charge.
#[cfg(test)]
pub(crate) fn one(price: Price, currency: &str, daily: Option<f64>) -> Tariffs {
    Tariffs {
        currency: currency.into(),
        media: [(
            ELECTRICITY,
            Medium {
                billing_day: None,
                tariffs: vec![Tariff {
                    valid_from: None,
                    price,
                    standing: daily.map(|amount| Standing {
                        amount,
                        per: Per::Day,
                    }),
                    capacity_fee: None,
                    calorific_value: None,
                }],
            },
        )]
        .into(),
    }
}

/// [`one`] at a fixed price.
#[cfg(test)]
pub(crate) fn fixed(price: f64, currency: &str, daily: Option<f64>) -> Tariffs {
    one(Price::Fixed(price), currency, daily)
}

/// [`one`] at a device's price as it gives it, `fallback` for an hour it
/// gives none.
#[cfg(test)]
pub(crate) fn device(device: &str, fallback: f64, currency: &str, daily: Option<f64>) -> Tariffs {
    one(
        Price::Device {
            device: device.into(),
            factor: 1.0,
            surcharge: 0.0,
            vat: 0.0,
            fallback,
        },
        currency,
        daily,
    )
}

#[cfg(test)]
mod tests;
