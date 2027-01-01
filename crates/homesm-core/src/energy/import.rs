//! Bringing in history (docs/contracts/api.md, "Energy", Bringing in
//! history): a supplier's or grid operator's CSV, or Home Assistant's
//! long-term statistics, read into the UTC hours of one meter part, each to
//! be written as a measured hour flagged `brought_in`.
//!
//! Pure: the request's choices ([`Ask`]), the hours the part may be given
//! ([`window`]) and whether it has a row for an hour (`stored`) come from the
//! caller, so every rule is tested without a database. A file is read twice:
//! its first lines, to tell its columns, decimal mark, unit and interval, then
//! line by line. Only the hours of the window are kept (at most 3 years,
//! 26,352 hours) with the minutes each register filled in them, and a meter's
//! last reading per register; never the file's rows.

use std::borrow::Cow;
use std::collections::BTreeMap;

use homesm_base::time::{
    DAY, HOUR, MINUTE, SECOND, civil_from_days, days_from_civil, days_in_month, format_rfc3339,
};
use homesm_base::tz::TimeZone;
use serde::Serialize;

use crate::history::{MAX_SPREAD, flag};

/// The largest file read; a larger body is `413 too_large`.
pub const MAX_BYTES: usize = 16 * 1024 * 1024;
/// Lines named in `skipped.lines`, the first ones.
pub const MAX_NAMED: usize = 20;
/// Hours in `sample`.
pub const SAMPLE_HOURS: usize = 5;
/// How far back from the part's first counted day hours may go, in years
/// by date.
pub const YEARS: i64 = 3;
/// Data lines (or JSON entries of one statistic) read first, to tell the
/// columns, the decimal mark, the unit and the interval.
const SAMPLE_LINES: usize = 300;
/// Distinct registers' and statistics' names kept.
const MAX_NAMES: usize = 20;
/// A header's fields given back, and the characters of each.
const MAX_HEADER: usize = 100;
const NAME_CHARS: usize = 100;
/// Fields of a line read; a line of more is refused (`fields`), so a body
/// of one endless line costs no more than 200 fields.
const MAX_FIELDS: usize = 200;
/// Columns named in `columns`.
const MAX_COLUMNS: usize = 20;
/// Out-of-range hours remembered, so that a file's quarter hours or
/// registers count their hour once.
const RING: usize = 8;

/// `format` of the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Auto,
    SupplierCsv,
    HaStatistics,
}

/// The body's `Content-Type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Body {
    Csv,
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Times {
    Start,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    WattHour,
    KilowattHour,
}

impl Unit {
    fn wh(self) -> f64 {
        match self {
            Unit::WattHour => 1.0,
            Unit::KilowattHour => 1000.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decimal {
    Point,
    Comma,
}

/// The order of a date's day and month (`03-04-2026`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Dates {
    DayMonth,
    MonthDay,
}

/// What the request asks: its query, and the part's limit.
#[derive(Debug, Clone)]
pub struct Ask<'a> {
    pub format: Format,
    pub body: Body,
    /// `time_zone` of the request, else the home's.
    pub zone: &'a TimeZone,
    /// Whether `time_zone` was given: an Import Statistics JSON's own zone
    /// is used otherwise.
    pub zone_given: bool,
    pub column: Option<&'a str>,
    /// `kind`: `interval` (energy per interval) or `readings` (a meter's
    /// readings), putting right the guess.
    pub kind: Option<Kind>,
    pub times: Option<Times>,
    pub unit: Option<Unit>,
    pub decimal: Option<Decimal>,
    /// `dates`: day then month, or month then day, putting right the guess.
    pub dates: Option<Dates>,
    pub statistic: Option<&'a str>,
    /// The part's limit, a mean power in watts (`too_fast`): the statistics'
    /// own for an energy meter, `history::TotalRule::of(Some("watt_hour"),
    /// plug, whole_home).per_hour`.
    pub max_w: f64,
}

/// The hours a part may be given: from `from` to `until`, both local
/// midnights.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub from: i64,
    pub until: i64,
}

impl Window {
    /// Whether the UTC hour from `h` lies wholly in the window.
    pub fn holds(&self, h: i64) -> bool {
        h >= self.from && h + HOUR <= self.until
    }
}

/// The window of a part whose first hour HomeSM counted itself is
/// `first_counted` (none: it has counted none): up to the local midnight
/// that starts that hour's day, today's at the latest, and from the same
/// date [`YEARS`] years before (29 February taking 28 February).
pub fn window(zone: &TimeZone, first_counted: Option<i64>, now: i64) -> Window {
    let at = first_counted.map_or(now, |f| f.min(now));
    let day = zone.local_day(at);
    let (y, m, d) = civil_from_days(day);
    let back = days_from_civil(y - YEARS, m, d.min(days_in_month(y - YEARS, m)));
    Window {
        from: zone.at_day_time(back, 0),
        until: zone.at_day_time(day, 0),
    }
}

/// Why a request is refused before any file is read.
#[derive(Debug, Clone, PartialEq)]
pub enum Refused {
    /// Larger than [`MAX_BYTES`]: `413 too_large`.
    TooLarge,
    /// `400 bad_request`: JSON that is not JSON.
    BadRequest(String),
    /// `422 invalid` at `field` (`/column`, `/statistic`, `/format`).
    Invalid { field: &'static str, message: String },
}

/// An hour to write: the part's measured energy from `start`, a UTC hour.
#[derive(Debug, Clone, PartialEq)]
pub struct Hour {
    pub start: i64,
    pub wh: f64,
    /// It holds a share of a rise across missing readings.
    pub spread: bool,
}

impl Hour {
    /// The statistics flags it is written with.
    pub fn flags(&self) -> u32 {
        flag::BROUGHT_IN | if self.spread { flag::SPREAD } else { 0 }
    }
}

/// A file read: the answer (`EnergyImport`) and the hours to write, oldest
/// first.
#[derive(Debug, Clone, PartialEq)]
pub struct Read {
    pub answer: EnergyImport,
    pub hours: Vec<Hour>,
}

/// `EnergyImport` of the contract.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct EnergyImport {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<FormatRead>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<Problem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub separator: Option<Separator>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decimal: Option<Decimal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<Unit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit_named: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub energy: Option<Kind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub energy_named: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub times: Option<Times>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval_minutes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<Column>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registers: Option<Registers>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub statistic: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub statistics: Vec<Statistic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<String>,
    pub hours: u32,
    pub wh: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spread_hours: Option<u32>,
    pub skipped: Skipped,
    pub sample: Vec<SampleHour>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FormatRead {
    SupplierCsv,
    HaStatistics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    Empty,
    UnknownFormat,
    NoTime,
    NoEnergy,
    SeveralEnergy,
    SeveralStatistics,
    IntervalTooLong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Separator {
    Comma,
    Semicolon,
    Tab,
}

/// How the file gives its energy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The energy of each interval.
    Interval,
    /// A meter's readings: the energy is what they rose by.
    Reading,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Column {
    /// From 1; left out for a JSON key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
    pub name: String,
    #[serde(rename = "use")]
    pub use_: Use,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Use {
    Start,
    End,
    At,
    Energy,
    Reading,
    Register,
    Unit,
    Statistic,
}

/// One of a file's statistics, offered with `several_statistics`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Statistic {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

/// The statistics offered with `several_statistics`.
const OFFERED: usize = 100;
/// A statistic's id as the answer gives it and `statistic` takes it.
const ID_CHARS: usize = 255;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Registers {
    pub counted: Vec<String>,
    pub left_out: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Skipped {
    pub stored: u32,
    pub out_of_range: u32,
    pub unreadable: u32,
    pub resets: u32,
    pub gaps: u32,
    pub other: u32,
    pub lines: Vec<Named>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Named {
    pub line: u32,
    pub why: Why,
}

/// Why a line was not used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// Fewer fields than the columns read.
    Fields,
    /// Its time could not be read, or it is out of the order of the file's
    /// readings, or its interval is longer than an hour.
    Time,
    /// A local time the clocks skip that day.
    NoSuchTime,
    /// Its energy could not be read.
    Number,
    /// An interval read already.
    Twice,
    /// A negative energy per interval.
    Negative,
    /// More energy than the part's limit lets it draw in the time.
    TooFast,
    /// A reading lower than the one before.
    Reset,
    /// A reading more than 7 days after the one before.
    Gap,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SampleHour {
    pub start: String,
    pub wh: f64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub spread: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<SampleSkipped>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SampleSkipped {
    Stored,
    OutOfRange,
}

/// Reads `body` as `ask` says, into the hours of `window` that `stored`
/// does not have.
pub fn read(body: &[u8], ask: &Ask, window: Window, stored: &dyn Fn(i64) -> bool) -> Result<Read, Refused> {
    if body.len() > MAX_BYTES {
        return Err(Refused::TooLarge);
    }
    match ask.body {
        Body::Json => {
            if ask.format == Format::SupplierCsv {
                return Err(Refused::Invalid {
                    field: "/format",
                    message: "a JSON body is Home Assistant's statistics".into(),
                });
            }
            json::read(body, ask, window, stored)
        }
        Body::Csv => {
            let text = decode(body);
            let Some(table) = Table::of(&text) else {
                return Ok(problem(Problem::UnknownFormat, EnergyImport::default()));
            };
            let ha = match ask.format {
                Format::HaStatistics => true,
                Format::SupplierCsv => false,
                Format::Auto => table.header.as_ref().is_some_and(|h| ha_header(h)),
            };
            if ha {
                ha_csv(&table, ask, window, stored)
            } else {
                supplier(&table, ask, window, stored)
            }
        }
    }
}

/// An answer that read no hours, for `why`; its `format` is what was
/// tried, left out only when the body is no format at all.
fn problem(why: Problem, mut a: EnergyImport) -> Read {
    a.problem = Some(why);
    if why == Problem::UnknownFormat {
        a.format = None;
    }
    a.hours = 0;
    a.wh = 0.0;
    a.first = None;
    a.last = None;
    a.spread_hours = None;
    a.skipped = Skipped::default();
    a.sample = Vec::new();
    Read {
        answer: a,
        hours: Vec::new(),
    }
}

// --- Text -----------------------------------------------------------------

/// UTF-8 (a byte-order mark passed over), UTF-16 with its mark, else
/// Windows-1252.
fn decode(body: &[u8]) -> Cow<'_, str> {
    if let Some(rest) = body.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest);
    }
    if let Some(rest) = body.strip_prefix(&[0xFF, 0xFE]) {
        return Cow::Owned(utf16(rest, u16::from_le_bytes));
    }
    if let Some(rest) = body.strip_prefix(&[0xFE, 0xFF]) {
        return Cow::Owned(utf16(rest, u16::from_be_bytes));
    }
    match std::str::from_utf8(body) {
        Ok(s) => Cow::Borrowed(s),
        Err(_) => Cow::Owned(body.iter().map(|b| cp1252(*b)).collect()),
    }
}

fn utf16(b: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| unit(*c)).collect();
    String::from_utf16_lossy(&units)
}

fn cp1252(b: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
        '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    match b {
        0x80..=0x9F => HIGH.get(usize::from(b - 0x80)).copied().unwrap_or('\u{FFFD}'),
        _ => char::from(b),
    }
}

/// The lines with their numbers from 1, as an editor numbers them.
fn lines(text: &str) -> impl Iterator<Item = (u32, &str)> {
    let sep = if text.contains('\n') { '\n' } else { '\r' };
    text.split(sep).enumerate().map(|(i, l)| {
        (
            u32::try_from(i + 1).unwrap_or(u32::MAX),
            l.strip_suffix('\r').unwrap_or(l),
        )
    })
}

/// A line's fields: separated by `sep`, each in double quotes or not (`""`
/// a quote), spaces around them dropped; false, with the first
/// [`MAX_FIELDS`] and one more, for a line of more than [`MAX_FIELDS`].
fn split_into(line: &str, sep: char, out: &mut Vec<String>) -> bool {
    out.clear();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    quoted = false;
                }
            } else {
                field.push(c);
            }
        } else if c == '"' && field.trim().is_empty() {
            field.clear();
            quoted = true;
        } else if c == sep {
            out.push(field.trim().to_owned());
            field.clear();
            if out.len() > MAX_FIELDS {
                return false;
            }
        } else {
            field.push(c);
        }
    }
    out.push(field.trim().to_owned());
    out.len() <= MAX_FIELDS
}

fn cut(s: &str) -> String {
    s.chars().take(NAME_CHARS).collect()
}

/// A statistic's id, cut to [`ID_CHARS`].
fn cut_id(s: &str) -> String {
    s.chars().take(ID_CHARS).collect()
}

/// A header's words: lower case, split at anything not a letter or digit
/// and where a word of two letters or more goes on in capitals (`DateTo`),
/// so `kWh` stays one.
fn words(h: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    let chars: Vec<char> = h.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if c.is_alphanumeric() {
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if c.is_uppercase() && prev_lower && next_lower && cur.chars().count() >= 2 {
                out.push(std::mem::take(&mut cur));
            }
            prev_lower = c.is_lowercase();
            cur.extend(c.to_lowercase());
        } else {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn has(words: &[String], exact: &[&str], stems: &[&str]) -> bool {
    words
        .iter()
        .any(|w| exact.contains(&w.as_str()) || stems.iter().any(|s| w.contains(s)))
}

// Words of headers and registers, in German, Dutch, French and English.
const NOT_ENERGY: (&[&str], &[&str]) = (
    &[
        "p", "eur", "euro", "chf", "gbp", "pence", "tax", "vat", "btw", "mwst", "kw", "kvar", "kvarh", "id",
        "nr", "ean", "obis", "code", "meter", "mean", "min", "max", "created", "last", "count", "m3", "m³",
        "gas", "water", "unit", "eenheid", "einheit",
    ],
    &[
        "cost",
        "kosten",
        "price",
        "preis",
        "prijs",
        "prix",
        "charge",
        "leistung",
        "power",
        "vermogen",
        "puissance",
        "blind",
        "reactive",
        "status",
        "qualit",
        "kwaliteit",
        "temperat",
        "nummer",
        "number",
        "zählpunkt",
        "zaehlpunkt",
        "wasser",
        "reset",
    ],
);
const EXPORT: (&[&str], &[&str]) = (
    &["feed", "solar", "pv", "returned", "terug"],
    &[
        "einspeis",
        "eingespeist",
        "rückliefer",
        "ruecklief",
        "rückspeis",
        "teruglever",
        "invoeding",
        "injecti",
        "export",
        "product",
        "erzeugung",
        "opwek",
        "generat",
    ],
);
const READING: (&[&str], &[&str]) = (
    &["stand", "index", "sum", "state"],
    &[
        "zählerstand",
        "zaehlerstand",
        "meterstand",
        "reading",
        "relevé",
        "releve",
        "kumul",
        "cumul",
    ],
);
const INTERVAL: (&[&str], &[&str]) = (
    &["levering", "usage", "delta", "import", "imported", "delivered"],
    &[
        "verbrauch",
        "bezug",
        "consumption",
        "consommation",
        "consumo",
        "verbruik",
        "afname",
        "offtake",
        "prélève",
        "preleve",
    ],
);
const START: &[&str] = &[
    "von",
    "start",
    "from",
    "begin",
    "beginn",
    "van",
    "ab",
    "début",
    "debut",
    "inicio",
    "anfang",
    "startzeit",
    "starttime",
    "startdatum",
    "beginzeit",
];
const END: &[&str] = &[
    "bis",
    "end",
    "ende",
    "to",
    "tot",
    "einde",
    "fin",
    "until",
    "till",
    "endzeit",
    "endtime",
    "einddatum",
    "eindtijd",
];
const EPOCH: &[&str] = &["ts", "timestamp", "epoch", "unix", "zeitstempel"];
const UTC: &[&str] = &["utc", "gmt"];
const UNIT_HEAD: &[&str] = &["eenheid", "einheit", "unit", "unité", "unite", "unidad", "uom"];

/// What a number column's header says it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    NotEnergy,
    Export,
    Reading,
    Interval,
    Plain,
}

/// A header's words: energy returned before readings ("Zählerstand
/// Einspeisung" is returned), readings before what is not energy ("Meter
/// reading" is a reading, though "meter" alone is a meter's number).
fn class(w: &[String]) -> Class {
    if has(w, EXPORT.0, EXPORT.1) {
        Class::Export
    } else if has(w, READING.0, READING.1) {
        Class::Reading
    } else if has(w, NOT_ENERGY.0, NOT_ENERGY.1) {
        Class::NotEnergy
    } else if has(w, INTERVAL.0, INTERVAL.1) {
        Class::Interval
    } else {
        Class::Plain
    }
}

/// A register's value: energy drawn (`Afname Dag`, OBIS `1.8.x`) or not
/// (`Injectie Dag`, `2.8.x`); none when it says neither.
fn drawn(v: &str) -> Option<bool> {
    let w = words(v);
    if v.contains("2.8.") || has(&w, EXPORT.0, EXPORT.1) {
        Some(false)
    } else if v.contains("1.8.") || has(&w, INTERVAL.0, INTERVAL.1) {
        Some(true)
    } else {
        None
    }
}

/// A unit cell: its Wh per unit for kWh and Wh; `Some(None)` another unit
/// (m³, kvarh, MWh), left out; `None` not a unit.
fn unit_cell(v: &str) -> Option<Option<f64>> {
    match v.trim().to_lowercase().as_str() {
        "kwh" => Some(Some(1000.0)),
        "wh" => Some(Some(1.0)),
        "mwh" | "m³" | "m3" | "kvarh" | "kvah" | "varh" | "kw" | "l" | "liter" | "litre" | "gj" | "mj" => {
            Some(None)
        }
        _ => None,
    }
}

fn unit_of_words(w: &[String]) -> Option<Unit> {
    if w.iter().any(|x| x == "kwh") {
        Some(Unit::KilowattHour)
    } else if w.iter().any(|x| x == "wh") {
        Some(Unit::WattHour)
    } else {
        None
    }
}

// --- Times and numbers ------------------------------------------------------

/// A time as the file writes it: an instant, or a local civil time read as
/// UTC (milliseconds), to be read in the zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stamp {
    Utc(i64),
    Local(i64),
}

impl Stamp {
    fn ms(self) -> i64 {
        match self {
            Stamp::Utc(t) | Stamp::Local(t) => t,
        }
    }
}

fn digits(s: &str) -> Option<u32> {
    if s.is_empty() || s.len() > 4 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// `H:MM`, `HH:MM`, `HH:MM:SS`, with a fraction of a second or not;
/// `24:00` the end of the day. Seconds since midnight, rounded.
fn parse_clock(s: &str) -> Option<u32> {
    let mut parts = s.split(':');
    let h = parts.next().filter(|p| !p.is_empty() && p.len() <= 2)?;
    let m = parts.next().filter(|p| p.len() == 2)?;
    let sec = parts.next();
    if parts.next().is_some() {
        return None;
    }
    let (h, m) = (digits(h)?, digits(m)?);
    let sec = match sec {
        None => 0,
        Some(x) => {
            let whole = x.split(['.', ',']).next()?;
            if whole.len() != 2 {
                return None;
            }
            digits(whole)?
        }
    };
    if m > 59 || sec > 59 || h > 24 || (h == 24 && (m, sec) != (0, 0)) {
        return None;
    }
    Some(h * 3600 + m * 60 + sec)
}

/// `dd.mm.yyyy`, `dd-mm-yyyy` (one-digit days and months too, month first
/// when `day_first` is false) or `yyyy-mm-dd`: days since 1970.
fn parse_date(s: &str, day_first: bool) -> Option<i64> {
    let (sep, ymd) = if s.contains('.') {
        ('.', false)
    } else if s.get(4..5) == Some("-") {
        ('-', true)
    } else {
        ('-', false)
    };
    let p: Vec<&str> = s.split(sep).collect();
    let [a, b, c] = p.as_slice() else {
        return None;
    };
    let (y, m, d) = if ymd {
        if a.len() != 4 || b.len() != 2 || c.len() != 2 {
            return None;
        }
        (digits(a)?, digits(b)?, digits(c)?)
    } else {
        if a.is_empty() || a.len() > 2 || b.is_empty() || b.len() > 2 || c.len() != 4 {
            return None;
        }
        let (a, b) = (digits(a)?, digits(b)?);
        if day_first {
            (digits(c)?, b, a)
        } else {
            (digits(c)?, a, b)
        }
    };
    let y = i64::from(y);
    if !(1970..=2200).contains(&y) || !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) {
        return None;
    }
    Some(days_from_civil(y, m, d))
}

/// An offset east of UTC in seconds: `+01:00`, `+0100`, `+01`.
fn parse_offset(s: &str) -> Option<i64> {
    let (sign, rest) = match s.as_bytes().first()? {
        b'+' => (1, s.get(1..)?),
        b'-' => (-1, s.get(1..)?),
        _ => return None,
    };
    let rest = rest.replace(':', "");
    let (h, m) = match rest.len() {
        2 => (digits(&rest)?, 0),
        4 => (digits(rest.get(..2)?)?, digits(rest.get(2..)?)?),
        _ => return None,
    };
    if h > 14 || m > 59 {
        return None;
    }
    Some(sign * i64::from(h * 3600 + m * 60))
}

/// A date and a time in one field, `T` or a space between them, with `Z`,
/// an offset, ` UTC` or nothing after; nothing after is local unless
/// `naive_utc`.
fn parse_datetime(s: &str, naive_utc: bool, day_first: bool) -> Option<Stamp> {
    let split = s.find(['T', 't', ' '])?;
    let days = parse_date(s.get(..split)?, day_first)?;
    let mut rest = s.get(split + 1..)?.trim();
    let mut utc = naive_utc;
    let mut offset = None;
    for suffix in [" UTC", " GMT", "UTC", "Z", "z"] {
        if let Some(r) = rest.strip_suffix(suffix) {
            rest = r.trim_end();
            utc = true;
            offset = Some(0);
            break;
        }
    }
    if offset.is_none()
        && let Some(i) = rest.find(['+', '-'])
    {
        offset = Some(parse_offset(rest.get(i..)?)?);
        rest = rest.get(..i)?.trim_end();
    }
    let secs = parse_clock(rest)?;
    let naive = days * DAY + i64::from(secs) * SECOND;
    Some(match offset {
        Some(o) => Stamp::Utc(naive - o * SECOND),
        None if utc => Stamp::Utc(naive),
        None => Stamp::Local(naive),
    })
}

/// The end of the last year a time may be in, 2200, as for a date
/// ([`parse_date`]): milliseconds since 1970.
const EPOCH_END: f64 = 7_289_654_400_000.0;

/// Seconds or milliseconds since 1970, up to [`EPOCH_END`]: the hours of a
/// number at the end of what an instant holds would never come to an end.
fn epoch(v: f64) -> Option<Stamp> {
    let ms = if v > 1e11 { v } else { v * 1000.0 };
    (v > 0.0 && ms < EPOCH_END).then(|| Stamp::Utc(ms.round() as i64))
}

/// A number by its decimal mark: the other mark, spaces and `'` are
/// thousands separators, between groups of three digits only; an exponent
/// is read.
fn number(s: &str, dec: Decimal) -> Option<f64> {
    let s = s.trim();
    let (mark, group) = match dec {
        Decimal::Point => ('.', ','),
        Decimal::Comma => (',', '.'),
    };
    let seps = [group, ' ', '\u{a0}', '\u{202f}', '\''];
    let (int, frac) = match s.split_once(mark) {
        Some((i, f)) => (i, Some(f)),
        None => (s, None),
    };
    let (sign, int) = match int.strip_prefix(['+', '-']) {
        Some(rest) => (int.get(..1)?, rest),
        None => ("", int),
    };
    let groups: Vec<&str> = int.split(seps).collect();
    if let [first, rest @ ..] = groups.as_slice()
        && !rest.is_empty()
        && (!(1..=3).contains(&first.len()) || rest.iter().any(|g| g.len() != 3))
    {
        return None;
    }
    let mut t = format!("{sign}{}", groups.concat());
    if let Some(f) = frac {
        if f.contains(seps) || f.contains(mark) {
            return None;
        }
        t.push('.');
        t.push_str(f);
    }
    if !t.bytes().any(|b| b.is_ascii_digit())
        || !t.bytes().all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b))
    {
        return None;
    }
    t.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn is_number(s: &str) -> bool {
    number(s, Decimal::Point).is_some() || number(s, Decimal::Comma).is_some()
}

/// What a number says of its decimal mark, if anything: `1.234,5` and
/// `0,25` a comma, `1,234.5` and `0.25` a point, `1,234` nothing.
fn vote(s: &str) -> Option<Decimal> {
    let s = s.trim().trim_start_matches(['+', '-']);
    let (p, c) = (s.rfind('.'), s.rfind(','));
    let ambiguous = |at: usize| {
        let (int, frac) = (s.get(..at).unwrap_or(""), s.get(at + 1..).unwrap_or(""));
        frac.len() == 3 && (1..=3).contains(&int.len()) && int != "0"
    };
    match (p, c) {
        (Some(p), Some(c)) => Some(if c > p { Decimal::Comma } else { Decimal::Point }),
        (None, Some(_)) if s.matches(',').count() > 1 => Some(Decimal::Point),
        (None, Some(c)) => (!ambiguous(c)).then_some(Decimal::Comma),
        (Some(_), None) if s.matches('.').count() > 1 => Some(Decimal::Comma),
        (Some(p), None) => (!ambiguous(p)).then_some(Decimal::Point),
        (None, None) => None,
    }
}

/// Whether the dates among `cells` (`03-04-2026`, `03.04.2026`) are day
/// first: a first field above 12 is a day, a second field above 12 a day
/// too; month first only when the file's dates say so and nothing else,
/// day first when nothing tells.
fn day_first_of<'c>(cells: impl Iterator<Item = &'c str>) -> bool {
    let (mut day, mut month) = (false, false);
    for c in cells {
        let date = c.split(['T', 't', ' ']).next().unwrap_or("");
        if date.get(4..5) == Some("-") {
            continue;
        }
        let mut p = date.split(['.', '-']);
        let (Some(a), Some(b), Some(_)) = (p.next(), p.next(), p.next()) else {
            continue;
        };
        match (digits(a), digits(b)) {
            (Some(a), _) if a > 12 => day = true,
            (_, Some(b)) if b > 12 => month = true,
            _ => {}
        }
    }
    !(month && !day)
}

/// The decimal mark of `cells`: by their votes, else by the separator.
fn decimal_of<'c>(cells: impl Iterator<Item = &'c str>, sep: Option<char>) -> Decimal {
    let (mut point, mut comma) = (0u32, 0u32);
    for c in cells {
        match vote(c) {
            Some(Decimal::Point) => point += 1,
            Some(Decimal::Comma) => comma += 1,
            None => {}
        }
    }
    if comma > point {
        Decimal::Comma
    } else if point > comma {
        Decimal::Point
    } else if matches!(sep, Some(';') | Some('\t')) {
        Decimal::Comma
    } else {
        Decimal::Point
    }
}

/// The instants a local civil time stands for in `zone`: none in the hour
/// the clocks skip, two in the hour they repeat, earlier first.
fn candidates(zone: &TimeZone, naive: i64) -> Vec<i64> {
    let mut offs = vec![zone.offset_at(naive - DAY), zone.offset_at(naive + DAY)];
    offs.dedup();
    let mut c: Vec<i64> = offs
        .into_iter()
        .map(|o| naive - o * SECOND)
        .filter(|u| offs_match(zone, *u, naive))
        .collect();
    c.sort_unstable();
    c.dedup();
    c
}

/// The instant the clocks skip from, when `naive` is it (02:00 when they
/// go to 03:00): an interval that ends there, or a reading then, is that
/// moment.
fn transition(zone: &TimeZone, naive: i64) -> Option<i64> {
    let before = zone.offset_at(naive - DAY);
    let utc = naive - before * SECOND;
    (zone.offset_at(utc) != before && zone.offset_at(utc - SECOND) == before).then_some(utc)
}

fn offs_match(zone: &TimeZone, utc: i64, naive: i64) -> bool {
    utc + zone.offset_at(utc) * SECOND == naive
}

/// The most usual positive step between `times`, in order; none for fewer
/// than two.
fn usual_step(times: &[i64]) -> Option<i64> {
    let mut steps: BTreeMap<i64, u32> = BTreeMap::new();
    for w in times.windows(2) {
        if let [a, b] = w {
            let d = (b - a).abs();
            if d > 0 {
                *steps.entry(d).or_default() += 1;
            }
        }
    }
    steps
        .iter()
        .max_by(|x, y| x.1.cmp(y.1).then(y.0.cmp(x.0)))
        .map(|(d, _)| *d)
}

/// A household's most: the guess of a unit takes Wh where the figures as
/// kWh would draw more, whatever the part's own limit.
const GUESS_W: f64 = 43_000.0;

/// The unit when the file names none: kWh, unless the figures read as kWh
/// would draw more than a household does ([`GUESS_W`]) (`per_interval`,
/// the file's figures, each over `interval` ms).
fn guess_unit(mut per_interval: Vec<f64>, interval: i64) -> Unit {
    per_interval.retain(|v| *v > 0.0);
    if per_interval.is_empty() || interval <= 0 {
        return Unit::KilowattHour;
    }
    per_interval.sort_by(f64::total_cmp);
    let median = per_interval.get(per_interval.len() / 2).copied().unwrap_or(0.0);
    let watts = median * 1000.0 / (interval as f64 / HOUR as f64);
    if watts > GUESS_W {
        Unit::WattHour
    } else {
        Unit::KilowattHour
    }
}

/// An interval in whole minutes, at least 1.
fn minutes(ms: i64) -> u32 {
    u32::try_from(((ms + MINUTE / 2) / MINUTE).max(1)).unwrap_or(60)
}

/// The unit of a unit cell's Wh per unit.
fn unit_by(wh_per_unit: f64) -> Unit {
    if wh_per_unit < 2.0 {
        Unit::WattHour
    } else {
        Unit::KilowattHour
    }
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

// --- The hours --------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
struct Acc {
    wh: f64,
    spread: bool,
}

#[derive(Debug, Clone, Copy)]
struct Prev {
    naive: i64,
    utc: i64,
    up: Option<bool>,
}

/// A start-only or end-only row's neighbours: the row that waits for the
/// next one, the time before, and the step to it.
#[derive(Debug, Clone, Copy, Default)]
struct Step {
    pend: Option<(u32, i64, f64)>,
    prev: Option<i64>,
    gap: Option<i64>,
}

#[derive(Debug, Clone, Copy)]
struct Last {
    t: i64,
    v: f64,
    line: u32,
    up: Option<bool>,
}

/// Where the file's intervals and readings go: the window's hours, by the
/// minutes each register (`series`) filled.
struct Sink<'z> {
    zone: &'z TimeZone,
    window: Window,
    max_w: f64,
    interval: i64,
    /// The previous time of each time column (0 start, 1 end) and series,
    /// for the hour the clocks repeat.
    prev: BTreeMap<(u8, u16), Prev>,
    local: bool,
    hours: BTreeMap<i64, Acc>,
    filled: BTreeMap<(i64, u16), u64>,
    sample: Vec<(i64, Acc)>,
    ring: [i64; RING],
    ring_at: usize,
    last: BTreeMap<u16, Last>,
    /// Start-only (0) and end-only (1) rows by series.
    steps: BTreeMap<(u8, u16), Step>,
    /// Home Assistant's `state`: a reading lower than the one before is a
    /// new cycle from 0, not a reset.
    cycles: bool,
    sk: Skipped,
}

impl<'z> Sink<'z> {
    fn new(zone: &'z TimeZone, window: Window, max_w: f64, interval: i64) -> Sink<'z> {
        Sink {
            zone,
            window,
            max_w,
            interval,
            prev: BTreeMap::new(),
            local: false,
            hours: BTreeMap::new(),
            filled: BTreeMap::new(),
            sample: Vec::new(),
            ring: [i64::MIN; RING],
            ring_at: 0,
            last: BTreeMap::new(),
            steps: BTreeMap::new(),
            cycles: false,
            sk: Skipped::default(),
        }
    }

    fn refuse(&mut self, line: u32, why: Why) {
        match why {
            Why::Reset => self.sk.resets += 1,
            Why::Gap => self.sk.gaps += 1,
            _ => self.sk.unreadable += 1,
        }
        // The first lines by their number, whatever order they were
        // decided in.
        if self.sk.lines.len() < MAX_NAMED || self.sk.lines.last().is_some_and(|l| l.line > line) {
            self.sk.lines.push(Named { line, why });
            self.sk.lines.sort_by_key(|l| l.line);
            self.sk.lines.truncate(MAX_NAMED);
        }
    }

    fn other(&mut self) {
        self.sk.other += 1;
    }

    /// The instant of `st`, a time of column `src` in `series`. A local
    /// time the clocks repeat is read by its order: the first of the two
    /// after an earlier time, the second after a later one of that hour
    /// (the other way round in a file newest first).
    fn resolve(&mut self, src: u8, series: u16, st: Stamp) -> Result<i64, Why> {
        let key = (src, series);
        let p = self.prev.get(&key).copied();
        let (naive, utc) = match st {
            Stamp::Utc(t) => (t, t),
            Stamp::Local(n) => {
                self.local = true;
                let c = candidates(self.zone, n);
                let up = p
                    .and_then(|p| p.up)
                    .or_else(|| p.filter(|p| p.naive != n).map(|p| n > p.naive))
                    .unwrap_or(true);
                let chosen = match (c.as_slice(), p) {
                    ([], _) => match transition(self.zone, n) {
                        Some(t) if src == 1 => t,
                        _ => return Err(Why::NoSuchTime),
                    },
                    ([one], _) => *one,
                    ([early, late, ..], Some(p)) if up => {
                        if *early > p.utc {
                            *early
                        } else {
                            *late
                        }
                    }
                    ([early, late, ..], Some(p)) => {
                        if *late < p.utc {
                            *late
                        } else {
                            *early
                        }
                    }
                    ([early, ..], None) => *early,
                };
                (n, chosen)
            }
        };
        let up = match p {
            Some(p) if p.up.is_some() => p.up,
            Some(p) if naive != p.naive => Some(naive > p.naive),
            _ => None,
        };
        self.prev.insert(key, Prev { naive, utc, up });
        Ok(utc)
    }

    /// The instant of an interval's end `st` after its start `s`: of the
    /// clock time read on either side of a change of the clocks (03:00
    /// summer time or 02:00 winter time, both the moment they go back), and
    /// on the next day when the end's date is the start's (`Zeit bis`
    /// beside `Zeit von`), the first that is after the start and at most an
    /// hour after it; otherwise as any time.
    fn end_after(&mut self, series: u16, st: Stamp, s: i64, shared_date: bool) -> Result<i64, Why> {
        let Stamp::Local(n) = st else {
            return self.resolve(1, series, st);
        };
        let offsets = [self.zone.offset_at(n - DAY), self.zone.offset_at(n + DAY)];
        let days: &[i64] = if shared_date { &[0, DAY] } else { &[0] };
        let mut c: Vec<i64> = days
            .iter()
            .flat_map(|d| offsets.iter().map(move |o| n + d - o * SECOND))
            .filter(|e| *e > s && *e - s <= HOUR)
            .collect();
        c.sort_unstable();
        match c.first() {
            Some(e) => {
                self.local = true;
                self.prev.insert(
                    (1, series),
                    Prev {
                        naive: n,
                        utc: *e,
                        up: None,
                    },
                );
                Ok(*e)
            }
            None => self.resolve(1, series, st),
        }
    }

    /// A row of energy per interval: from its start, to its end, or both;
    /// an end beside a start is read against it ([`Sink::end_after`]).
    fn interval_row(
        &mut self,
        line: u32,
        series: u16,
        start: Option<Stamp>,
        end: Option<Stamp>,
        wh: f64,
        shared_date: bool,
    ) {
        let s = match start.map(|st| self.resolve(0, series, st)).transpose() {
            Ok(s) => s,
            Err(w) => return self.refuse(line, w),
        };
        let e = match (end, s) {
            (Some(en), Some(s)) => self.end_after(series, en, s, shared_date).map(Some),
            (Some(en), None) => self.resolve(1, series, en).map(Some),
            (None, _) => Ok(None),
        };
        let e = match e {
            Ok(e) => e,
            Err(w) => return self.refuse(line, w),
        };
        let (s, e) = match (s, e) {
            (Some(s), Some(e)) => (s, e),
            (Some(s), None) => return self.one_sided(line, series, 0, s, wh),
            (None, Some(e)) => return self.one_sided(line, series, 1, e, wh),
            (None, None) => return,
        };
        if e - s > HOUR {
            return self.refuse(line, Why::Time);
        }
        if let Err(w) = self.add(series, s, e, wh, false) {
            self.refuse(line, w);
        }
    }

    /// A row with only a start (`src` 0) or only an end (1): it lasts the
    /// step to the row beside it on the side it does not give (the next
    /// start, the end before) when that is shorter than the usual step, so
    /// a file whose step changes is read by each line's own times; a row
    /// waits for that neighbour while the file runs that way.
    fn one_sided(&mut self, line: u32, series: u16, src: u8, t: i64, wh: f64) {
        if wh < 0.0 {
            return self.refuse(line, Why::Negative);
        }
        let usual = self.interval;
        let k = if src == 0 { t } else { -t };
        let st = self.steps.entry((src, series)).or_default();
        let mut out: Vec<(u32, i64, f64, i64)> = Vec::new();
        match st.prev {
            None => st.pend = Some((line, k, wh)),
            Some(p) if k > p => {
                let gap = k - p;
                if let Some((l, pk, pw)) = st.pend.take() {
                    out.push((l, pk, pw, gap.min(usual)));
                }
                st.pend = Some((line, k, wh));
                st.gap = Some(gap);
            }
            Some(p) if k < p => {
                let gap = p - k;
                if let Some((l, pk, pw)) = st.pend.take() {
                    out.push((l, pk, pw, gap.min(usual)));
                }
                out.push((line, k, wh, gap.min(usual)));
                st.gap = Some(gap);
            }
            Some(_) => {
                let len = st.gap.unwrap_or(usual).min(usual);
                if let Some((l, pk, pw)) = st.pend.take() {
                    out.push((l, pk, pw, len));
                }
                out.push((line, k, wh, len));
            }
        }
        st.prev = Some(k);
        for (l, k, w, len) in out {
            self.emit(l, series, src, k, w, len);
        }
    }

    fn emit(&mut self, line: u32, series: u16, src: u8, k: i64, wh: f64, len: i64) {
        let (s, e) = if src == 0 { (k, k + len) } else { (-k - len, -k) };
        if let Err(w) = self.add(series, s, e, wh, false) {
            self.refuse(line, w);
        }
    }

    /// The rows still waiting, each with the step before it.
    fn flush(&mut self) {
        let usual = self.interval;
        let waiting: Vec<(u8, u16, u32, i64, f64, i64)> = self
            .steps
            .iter_mut()
            .filter_map(|((src, series), st)| {
                let len = st.gap.unwrap_or(usual).min(usual);
                st.pend.take().map(|(l, k, w)| (*src, *series, l, k, w, len))
            })
            .collect();
        for (src, series, l, k, w, len) in waiting {
            self.emit(l, series, src, k, w, len);
        }
    }

    /// A meter's reading, at its end or at its start's interval's end.
    fn reading_row(&mut self, line: u32, series: u16, start: Option<Stamp>, end: Option<Stamp>, v: f64) {
        let t = match (end, start) {
            (Some(e), _) => self.resolve(1, series, e),
            (None, Some(s)) => self.resolve(0, series, s).map(|t| t + self.interval),
            (None, None) => return,
        };
        match t {
            Ok(t) => self.reading(line, series, t, v),
            Err(w) => self.refuse(line, w),
        }
    }

    /// What the meter rose by since its reading before, between them.
    fn reading(&mut self, line: u32, series: u16, t: i64, v: f64) {
        let Some(last) = self.last.get(&series).copied() else {
            self.last.insert(series, Last { t, v, line, up: None });
            return;
        };
        if t == last.t {
            if v != last.v {
                self.refuse(line, Why::Twice);
            }
            return;
        }
        let up = last.up.unwrap_or(t > last.t);
        if (t > last.t) != up {
            return self.refuse(line, Why::Time);
        }
        // A reading less than a minute after the one before waits: what the
        // meter rose by counts with the next reading's.
        if (t - last.t).abs() < MINUTE {
            return;
        }
        self.last.insert(
            series,
            Last {
                t,
                v,
                line,
                up: Some(up),
            },
        );
        let ((t0, v0), (t1, v1), named) = if up {
            ((last.t, last.v), (t, v), line)
        } else {
            ((t, v), (last.t, last.v), last.line)
        };
        let rise = if v1 >= v0 {
            v1 - v0
        } else if self.cycles {
            v1
        } else {
            return self.refuse(named, Why::Reset);
        };
        if t1 - t0 > MAX_SPREAD {
            return self.refuse(named, Why::Gap);
        }
        let spread = t1 - t0 > self.interval.max(MINUTE) * 3 / 2;
        if let Err(w) = self.add(series, t0, t1, rise, spread) {
            self.refuse(named, w);
        }
    }

    /// `wh` from `s` to `e` into the UTC hours, by time where it crosses
    /// one; refused when it is negative, too fast or fills a minute of its
    /// register filled already.
    fn add(&mut self, series: u16, s: i64, e: i64, wh: f64, spread: bool) -> Result<(), Why> {
        if !wh.is_finite() {
            return Err(Why::Number);
        }
        if wh < 0.0 {
            return Err(Why::Negative);
        }
        let minute = |t: i64| (t + MINUTE / 2).div_euclid(MINUTE) * MINUTE;
        let (s, e) = (minute(s), minute(e));
        if e <= s {
            return Err(Why::Time);
        }
        let span = (e - s) as f64;
        if wh / (span / HOUR as f64) > self.max_w {
            return Err(Why::TooFast);
        }
        let mut pieces = Vec::new();
        let mut h = s.div_euclid(HOUR) * HOUR;
        while h < e {
            let (a, b) = (s.max(h), e.min(h + HOUR));
            let (lo, hi) = ((a - h) / MINUTE, (b - h) / MINUTE);
            let mask = ((1u64 << (hi - lo)) - 1) << lo;
            pieces.push((h, mask, wh * (b - a) as f64 / span));
            h += HOUR;
        }
        for (h, mask, _) in &pieces {
            if self.window.holds(*h) && self.filled.get(&(*h, series)).is_some_and(|f| f & mask != 0) {
                return Err(Why::Twice);
            }
        }
        for (h, mask, x) in pieces {
            if self.window.holds(h) {
                *self.filled.entry((h, series)).or_insert(0) |= mask;
                let a = self.hours.entry(h).or_default();
                a.wh += x;
                a.spread |= spread;
            } else if !self.ring.contains(&h) {
                self.sk.out_of_range += 1;
                if let Some(slot) = self.ring.get_mut(self.ring_at) {
                    *slot = h;
                }
                self.ring_at = (self.ring_at + 1) % RING;
            }
            if let Some((_, a)) = self.sample.iter_mut().find(|(sh, _)| *sh == h) {
                a.wh += x;
                a.spread |= spread;
            } else if self.sample.len() < SAMPLE_HOURS {
                self.sample.push((h, Acc { wh: x, spread }));
            }
        }
        Ok(())
    }

    /// The hours to write and the answer's figures.
    fn finish(mut self, mut a: EnergyImport, stored: &dyn Fn(i64) -> bool) -> Read {
        self.flush();
        let mut sk = self.sk;
        let mut hours = Vec::new();
        for (h, acc) in &self.hours {
            if stored(*h) {
                sk.stored += 1;
            } else {
                hours.push(Hour {
                    start: *h,
                    wh: acc.wh,
                    spread: acc.spread,
                });
            }
        }
        a.sample = self
            .sample
            .iter()
            .map(|(h, acc)| SampleHour {
                start: format_rfc3339(*h),
                wh: round1(acc.wh),
                spread: acc.spread,
                skipped: if !self.window.holds(*h) {
                    Some(SampleSkipped::OutOfRange)
                } else if stored(*h) {
                    Some(SampleSkipped::Stored)
                } else {
                    None
                },
            })
            .collect();
        if self.local {
            a.time_zone = Some(self.zone.name.clone());
        }
        a.hours = u32::try_from(hours.len()).unwrap_or(u32::MAX);
        a.wh = round1(hours.iter().map(|h| h.wh).sum());
        a.first = hours.first().map(|h| format_rfc3339(h.start));
        a.last = hours.last().map(|h| format_rfc3339(h.start));
        a.spread_hours = Some(u32::try_from(hours.iter().filter(|h| h.spread).count()).unwrap_or(u32::MAX));
        a.skipped = sk;
        if hours.is_empty() && a.sample.is_empty() && a.skipped.lines.is_empty() && a.problem.is_none() {
            a.problem = Some(Problem::Empty);
        }
        Read { answer: a, hours }
    }
}

/// Up to [`MAX_NAMES`] distinct names, by first seen.
#[derive(Debug, Default)]
struct Names(Vec<String>);

impl Names {
    /// Its number, or the last one's past the limit.
    fn at(&mut self, v: &str) -> u16 {
        if let Some(i) = self.0.iter().position(|x| x == v) {
            return u16::try_from(i).unwrap_or(u16::MAX);
        }
        if self.0.len() < MAX_NAMES {
            self.0.push(cut(v));
        }
        u16::try_from(self.0.len().saturating_sub(1)).unwrap_or(u16::MAX)
    }
}

// --- CSV --------------------------------------------------------------------

/// A CSV file's layout: its separator, header and first data lines.
struct Table<'t> {
    text: &'t str,
    sep: char,
    header: Option<Vec<String>>,
    /// The first data line's number.
    data_from: Option<u32>,
    /// The first data lines' fields.
    sample: Vec<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Cell {
    Empty,
    Text,
    Number,
    Clock,
    Date,
    DateTime,
}

fn cell(s: &str) -> Cell {
    if s.is_empty() {
        Cell::Empty
    } else if parse_clock(s).is_some() {
        Cell::Clock
    } else if parse_date(s, true).or_else(|| parse_date(s, false)).is_some() {
        Cell::Date
    } else if parse_datetime(s, false, true)
        .or_else(|| parse_datetime(s, false, false))
        .is_some()
    {
        Cell::DateTime
    } else if is_number(s) {
        Cell::Number
    } else {
        Cell::Text
    }
}

/// A header: words, no time and no number.
fn head_like(f: &[String]) -> bool {
    let kinds: Vec<Cell> = f.iter().map(|x| cell(x)).collect();
    kinds.contains(&Cell::Text) && kinds.iter().all(|k| matches!(k, Cell::Text | Cell::Empty))
}

/// A key with its value before the header: at most two fields filled, the
/// first words, in a file of more columns.
fn key_value(f: &[String], width: usize) -> bool {
    let filled: Vec<&String> = f.iter().filter(|x| !x.is_empty()).collect();
    width > 2 && filled.len() <= 2 && filled.first().is_some_and(|x| cell(x) == Cell::Text)
}

/// Whether two lines hold times in the same columns wherever both are
/// filled: a number beside a word is a value that did not read, not another
/// kind of line.
fn same_kinds(a: &[String], b: &[String]) -> bool {
    let time = |c: Cell| c >= Cell::Clock;
    a.iter().zip(b).all(|(x, y)| {
        let (x, y) = (cell(x), cell(y));
        x == Cell::Empty || y == Cell::Empty || x == y || !time(x) && !time(y)
    })
}

fn sep_name(sep: char) -> Separator {
    match sep {
        ';' => Separator::Semicolon,
        '\t' => Separator::Tab,
        _ => Separator::Comma,
    }
}

impl<'t> Table<'t> {
    /// The layout of `text`; none when it is not a table of two columns or
    /// more. The first data line is the first line of the file's fields
    /// that is neither words alone nor a key with its value (a meter's
    /// number, as Excel pads it: `Zählernummer;12345678;;`) and whose times
    /// are in the columns the line after it has them in (a period's dates
    /// are not); the header is the last line of words before it.
    fn of(text: &'t str) -> Option<Table<'t>> {
        let mut f = Vec::new();
        let mut raw: Vec<(u32, &str)> = lines(text)
            .filter(|(_, l)| !l.trim().is_empty())
            .take(80)
            .collect();
        let mut skip_to = 0;
        let mut forced = None;
        if let Some((n, l)) = raw.first().copied()
            && let Some(rest) = l.trim().strip_prefix("sep=")
        {
            forced = rest.chars().next();
            skip_to = n;
            raw.remove(0);
        }
        let (sep, width) = match forced {
            Some(sep) => {
                let w = raw.first().map_or(2, |(_, l)| {
                    split_into(l, sep, &mut f);
                    f.len()
                });
                (sep, w)
            }
            None => guess_sep(&raw)?,
        };
        let first: Vec<(u32, Vec<String>)> = raw
            .iter()
            .map(|(n, l)| {
                split_into(l, sep, &mut f);
                (*n, f.clone())
            })
            .collect();
        let is_data = |i: usize| -> bool {
            let Some((_, x)) = first.get(i) else {
                return false;
            };
            if x.len() < width || x.len() > MAX_FIELDS || head_like(x) || key_value(x, width) {
                return false;
            }
            match first.get(i + 1) {
                Some((_, next)) if !key_value(next, width) => same_kinds(x, next),
                _ => true,
            }
        };
        let d = (0..first.len()).find(|i| is_data(*i));
        let header = first
            .get(..d.unwrap_or(first.len()))
            .and_then(|before| {
                before
                    .iter()
                    .rev()
                    .find(|(_, x)| x.len() + 1 >= width && head_like(x))
            })
            .map(|(_, x)| x.clone());
        let data_from = d.and_then(|d| first.get(d)).map(|(n, _)| *n);
        let mut sample = Vec::new();
        if let Some(from) = data_from {
            for (n, l) in lines(text) {
                if n < from || n <= skip_to || l.trim().is_empty() {
                    continue;
                }
                if split_into(l, sep, &mut f) && f.iter().any(|x| !x.is_empty()) {
                    sample.push(f.clone());
                }
                if sample.len() >= SAMPLE_LINES {
                    break;
                }
            }
        }
        Some(Table {
            text,
            sep,
            header,
            data_from,
            sample,
        })
    }

    fn width(&self) -> usize {
        self.header
            .as_ref()
            .map_or(0, Vec::len)
            .max(self.sample.iter().map(Vec::len).max().unwrap_or(0))
    }

    fn name(&self, i: usize) -> String {
        self.header
            .as_ref()
            .and_then(|h| h.get(i))
            .map_or_else(|| format!("{}", i + 1), |n| cut(n))
    }

    fn head_words(&self, i: usize) -> Vec<String> {
        self.header
            .as_ref()
            .and_then(|h| h.get(i))
            .map_or_else(Vec::new, |n| words(n))
    }

    /// The most usual kind of cell of column `i` in the first data lines.
    fn kind(&self, i: usize) -> Cell {
        let mut n: BTreeMap<Cell, u32> = BTreeMap::new();
        for row in &self.sample {
            let c = row.get(i).map_or(Cell::Empty, |x| cell(x));
            if c != Cell::Empty {
                *n.entry(c).or_default() += 1;
            }
        }
        n.iter()
            .max_by(|a, b| a.1.cmp(b.1).then(a.0.cmp(b.0)))
            .map_or(Cell::Empty, |(c, _)| *c)
    }

    fn answer_base(&self) -> EnergyImport {
        EnergyImport {
            separator: Some(sep_name(self.sep)),
            header: self
                .header
                .as_ref()
                .map(|h| h.iter().take(MAX_HEADER).map(|x| cut(x)).collect()),
            ..EnergyImport::default()
        }
    }

    /// Every data line, with its number.
    fn rows(&self) -> impl Iterator<Item = (u32, &'t str)> + '_ {
        let from = self.data_from.unwrap_or(u32::MAX);
        lines(self.text).filter(move |(n, l)| *n >= from && !l.trim().is_empty())
    }
}

/// The separator that gives the first lines the same number of fields, two
/// or more; on a tie the one of more fields, then `;`, tab, `,`.
fn guess_sep(first: &[(u32, &str)]) -> Option<(char, usize)> {
    let mut f = Vec::new();
    let mut best: Option<(usize, usize, char)> = None;
    for sep in [';', '\t', ','] {
        let mut counts: BTreeMap<usize, usize> = BTreeMap::new();
        for (_, l) in first.iter().take(40) {
            split_into(l, sep, &mut f);
            *counts.entry(f.len()).or_default() += 1;
        }
        let Some((width, score)) = counts
            .iter()
            .filter(|(w, _)| **w >= 2)
            .max_by(|a, b| a.1.cmp(b.1).then(a.0.cmp(b.0)))
            .map(|(w, s)| (*w, *s))
        else {
            continue;
        };
        if best.is_none_or(|(s, w, _)| (score, width) > (s, w)) {
            best = Some((score, width, sep));
        }
    }
    best.map(|(_, w, sep)| (sep, w))
}

/// Where a row's time is: one field of date and time, a date field and a
/// clock field, or seconds since 1970.
#[derive(Debug, Clone)]
enum Src {
    DateTime { col: usize, utc: bool },
    DateClock { date: usize, clock: usize, utc: bool },
    Epoch { col: usize },
    Day { col: usize, utc: bool },
}

impl Src {
    fn cols(&self) -> Vec<usize> {
        match self {
            Src::DateTime { col, .. } | Src::Epoch { col } | Src::Day { col, .. } => vec![*col],
            Src::DateClock { date, clock, .. } => vec![*date, *clock],
        }
    }
    fn stamp(&self, f: &[String], dec: Decimal, day_first: bool) -> Option<Stamp> {
        let get = |i: usize| f.get(i).map(String::as_str);
        let at = |utc: bool, t: i64| if utc { Stamp::Utc(t) } else { Stamp::Local(t) };
        match self {
            Src::DateTime { col, utc } => parse_datetime(get(*col)?, *utc, day_first),
            Src::DateClock { date, clock, utc } => {
                let d = parse_date(get(*date)?, day_first)?;
                let s = parse_clock(get(*clock)?)?;
                Some(at(*utc, d * DAY + i64::from(s) * SECOND))
            }
            Src::Epoch { col } => {
                let x = get(*col)?;
                let other = match dec {
                    Decimal::Point => Decimal::Comma,
                    Decimal::Comma => Decimal::Point,
                };
                epoch(number(x, dec).or_else(|| number(x, other))?)
            }
            Src::Day { col, utc } => Some(at(*utc, parse_date(get(*col)?, day_first)? * DAY)),
        }
    }
    fn uses_date(&self) -> Option<usize> {
        match self {
            Src::DateClock { date, .. } => Some(*date),
            _ => None,
        }
    }
}

/// How the rows of a CSV file are read.
struct Plan {
    decimal: Decimal,
    /// Day before month in dates like `03-04-2026`.
    day_first: bool,
    start: Option<Src>,
    end: Option<Src>,
    values: Vec<usize>,
    kind: Kind,
    register: Option<usize>,
    unit_col: Option<usize>,
    unit: Unit,
    /// The statistic columns (`statistic_id`, `metadata_id`) and the one
    /// read (Home Assistant's): a row is its when either says so.
    statistic: Option<(Vec<usize>, String)>,
}

impl Plan {
    fn need(&self) -> usize {
        let mut m = self.values.iter().copied().max().unwrap_or(0);
        for s in [&self.start, &self.end].into_iter().flatten() {
            m = m.max(s.cols().into_iter().max().unwrap_or(0));
        }
        for c in [self.register, self.unit_col].into_iter().flatten() {
            m = m.max(c);
        }
        m + 1
    }

    fn value(&self, f: &[String]) -> Option<f64> {
        row_value(f, &self.values, self.decimal, self.kind)
    }

    /// Every data line into `sink`; the registers counted and left out.
    fn run(&self, table: &Table, sink: &mut Sink) -> Registers {
        let need = self.need();
        let (mut counted, mut left) = (Names::default(), Names::default());
        let mut f = Vec::new();
        for (n, line) in table.rows() {
            let whole = split_into(line, table.sep, &mut f);
            if f.iter().all(String::is_empty) {
                continue;
            }
            if !whole || f.len() < need {
                sink.refuse(n, Why::Fields);
                continue;
            }
            if let Some((cols, want)) = &self.statistic
                && !cols.iter().any(|c| f.get(*c).is_some_and(|x| cut_id(x) == *want))
            {
                sink.other();
                continue;
            }
            let series = match self.register.and_then(|c| f.get(c)) {
                Some(r) => {
                    if drawn(r) == Some(true) {
                        counted.at(r)
                    } else {
                        left.at(r);
                        sink.other();
                        continue;
                    }
                }
                None => 0,
            };
            let factor = match self.unit_col.and_then(|c| f.get(c)) {
                Some(u) => match unit_cell(u) {
                    Some(Some(x)) => x,
                    Some(None) => {
                        sink.other();
                        continue;
                    }
                    None => self.unit.wh(),
                },
                None => self.unit.wh(),
            };
            let start = match &self.start {
                Some(s) => match s.stamp(&f, self.decimal, self.day_first) {
                    Some(t) => Some(t),
                    None => {
                        sink.refuse(n, Why::Time);
                        continue;
                    }
                },
                None => None,
            };
            let end = match &self.end {
                Some(s) => match s.stamp(&f, self.decimal, self.day_first) {
                    Some(t) => Some(t),
                    None => {
                        sink.refuse(n, Why::Time);
                        continue;
                    }
                },
                None => None,
            };
            // `Zeit bis` beside `Zeit von` on one date: the end may be the
            // next day's.
            let shared_date = matches!(
                (self.start.as_ref().and_then(Src::uses_date), self.end.as_ref().and_then(Src::uses_date)),
                (Some(a), Some(b)) if a == b
            );
            let Some(v) = self.value(&f) else {
                sink.refuse(n, Why::Number);
                continue;
            };
            match self.kind {
                Kind::Interval => sink.interval_row(n, series, start, end, v * factor, shared_date),
                Kind::Reading => sink.reading_row(n, series, start, end, v * factor),
            }
        }
        Registers {
            counted: counted.0,
            left_out: left.0,
        }
    }
}

/// A row's figure: its columns summed; for readings every one filled, for
/// energy per interval an empty one counting nothing beside a filled one.
fn row_value(f: &[String], values: &[usize], dec: Decimal, kind: Kind) -> Option<f64> {
    let mut sum = 0.0;
    let mut any = false;
    for c in values {
        let x = f.get(*c).map_or("", String::as_str);
        if x.is_empty() {
            if kind == Kind::Reading {
                return None;
            }
            continue;
        }
        sum += number(x, dec)?;
        any = true;
    }
    any.then_some(sum)
}

/// Whether figures in file order, each register's apart, are a meter's
/// readings: three or more, never falling (or, newest first, never
/// rising), moving somewhere, and at least 20 times larger than their
/// largest step.
fn looks_like_readings(series: &[Vec<f64>]) -> bool {
    let mut any = false;
    for v in series {
        if v.len() < 3 {
            continue;
        }
        let steps: Vec<f64> = v
            .windows(2)
            .filter_map(|w| match w {
                [x, y] => Some(y - x),
                _ => None,
            })
            .collect();
        let rising = steps.iter().all(|d| *d >= 0.0);
        let falling = steps.iter().all(|d| *d <= 0.0);
        let largest = steps.iter().fold(0.0_f64, |m, d| m.max(d.abs()));
        let smallest = v.iter().fold(f64::INFINITY, |m, x| m.min(x.abs()));
        if !(rising || falling) || largest == 0.0 || smallest <= 20.0 * largest {
            return false;
        }
        any = true;
    }
    any
}

/// A Home Assistant header: `statistic_id`, `metadata_id`, `start_ts`, or
/// `start` with `sum`, `state` or `delta`.
fn ha_header(h: &[String]) -> bool {
    let has = |n: &str| h.iter().any(|x| x.trim().eq_ignore_ascii_case(n));
    has("statistic_id")
        || has("metadata_id")
        || has("start_ts")
        || (has("start") && (has("sum") || has("state") || has("delta")))
}

/// The columns `column` names: by header or by number from 1.
fn named_columns(table: &Table, column: &str) -> Result<Vec<usize>, Refused> {
    let width = table.width();
    let mut out = Vec::new();
    for want in column.split('|').map(str::trim) {
        let by_name = table
            .header
            .as_ref()
            .and_then(|h| h.iter().position(|x| x.trim().eq_ignore_ascii_case(want)));
        let by_number = want
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=width).contains(n))
            .map(|n| n - 1);
        match by_number.or(by_name) {
            Some(i) => out.push(i),
            None => {
                return Err(Refused::Invalid {
                    field: "/column",
                    message: format!("the file has no column {want:?}"),
                });
            }
        }
    }
    Ok(out)
}

/// The statistics offered, the first [`OFFERED`], each unit cut to 20
/// characters.
fn offered(ids: impl Iterator<Item = (String, Option<String>)>) -> Vec<Statistic> {
    ids.take(OFFERED)
        .map(|(id, unit)| Statistic {
            id,
            unit: unit.map(|u| u.chars().take(20).collect()),
        })
        .collect()
}

fn column(i: usize, name: String, use_: Use) -> Column {
    Column {
        index: u32::try_from(i + 1).ok(),
        name,
        use_,
    }
}

/// The figures of the first data lines' energy columns, each register's
/// (counted ones only) apart, in file order.
fn by_register(
    table: &Table,
    values: &[usize],
    register: Option<usize>,
    dec: Decimal,
    kind: Kind,
) -> Vec<Vec<f64>> {
    let mut series: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for r in &table.sample {
        let key = match register.and_then(|c| r.get(c)) {
            Some(x) if drawn(x) == Some(true) => x.clone(),
            Some(_) => continue,
            None => String::new(),
        };
        if let Some(v) = row_value(r, values, dec, kind) {
            series.entry(key).or_default().push(v);
        }
    }
    series.into_values().collect()
}

/// A supplier's or grid operator's CSV.
fn supplier(table: &Table, ask: &Ask, window: Window, stored: &dyn Fn(i64) -> bool) -> Result<Read, Refused> {
    let mut a = table.answer_base();
    a.format = Some(FormatRead::SupplierCsv);
    if table.data_from.is_none() {
        return Ok(problem(Problem::Empty, a));
    }
    let width = table.width();
    let kinds: Vec<Cell> = (0..width).map(|i| table.kind(i)).collect();
    let heads: Vec<Vec<String>> = (0..width).map(|i| table.head_words(i)).collect();
    let role = |i: usize| -> Option<Times> {
        let w = heads.get(i)?;
        if has(w, START, &[]) {
            Some(Times::Start)
        } else if has(w, END, &[]) {
            Some(Times::End)
        } else {
            None
        }
    };
    // A `(UTC)` mark on any time column makes the file's times UTC.
    let utc = (0..width).any(|i| {
        matches!(kinds.get(i), Some(Cell::Clock | Cell::Date | Cell::DateTime))
            && heads.get(i).is_some_and(|w| has(w, UTC, &[]))
    });
    let of_kind = |k: Cell, r: Option<Times>| (0..width).find(|i| kinds.get(*i) == Some(&k) && role(*i) == r);
    let epoch_col = (0..width)
        .find(|i| kinds.get(*i) == Some(&Cell::Number) && heads.get(*i).is_some_and(|w| has(w, EPOCH, &[])));
    let src = |r: Option<Times>| -> Option<Src> {
        if let Some(col) = of_kind(Cell::DateTime, r) {
            return Some(Src::DateTime { col, utc });
        }
        let clock = of_kind(Cell::Clock, r);
        let date = of_kind(Cell::Date, r).or_else(|| clock.and(of_kind(Cell::Date, None)));
        match (date, clock) {
            (Some(date), Some(clock)) => Some(Src::DateClock { date, clock, utc }),
            (Some(col), None) if r.is_some() || of_kind(Cell::Clock, None).is_none() => {
                Some(Src::Day { col, utc })
            }
            _ => None,
        }
    };
    let mut start = src(Some(Times::Start));
    let mut end = src(Some(Times::End));
    let generic = src(None).or_else(|| epoch_col.map(|col| Src::Epoch { col }));

    // The energy.
    let time_cols: Vec<usize> = [&start, &end, &generic]
        .into_iter()
        .flatten()
        .flat_map(Src::cols)
        .collect();
    let numbers: Vec<usize> = (0..width)
        .filter(|i| kinds.get(*i) == Some(&Cell::Number) && !time_cols.contains(i))
        .collect();
    let classes: Vec<(usize, Class)> = numbers
        .iter()
        .map(|i| (*i, heads.get(*i).map_or(Class::Plain, |w| class(w))))
        .collect();
    let pick =
        |c: Class| -> Vec<usize> { classes.iter().filter(|(_, k)| *k == c).map(|(i, _)| *i).collect() };
    let (values, mut kind, plain) = if let Some(col) = ask.column {
        let v = named_columns(table, col)?;
        let class_of = |i: &usize| heads.get(*i).map_or(Class::Plain, |w| class(w));
        let reading = v.iter().all(|i| class_of(i) == Class::Reading);
        let plain = v.iter().all(|i| class_of(i) == Class::Plain);
        (v, if reading { Kind::Reading } else { Kind::Interval }, plain)
    } else {
        let (interval, plain, reading) = (pick(Class::Interval), pick(Class::Plain), pick(Class::Reading));
        if !interval.is_empty() {
            (interval, Kind::Interval, false)
        } else if plain.len() == 1 {
            (plain, Kind::Interval, true)
        } else if plain.len() > 1 {
            return Ok(problem(Problem::SeveralEnergy, a));
        } else if !reading.is_empty() {
            (reading, Kind::Reading, false)
        } else {
            return Ok(problem(Problem::NoEnergy, a));
        }
    };

    // Registers and units.
    let texts: Vec<usize> = (0..width)
        .filter(|i| kinds.get(*i) == Some(&Cell::Text))
        .collect();
    let register = texts.iter().copied().find(|i| {
        table
            .sample
            .iter()
            .any(|r| r.get(*i).is_some_and(|x| drawn(x).is_some()))
    });
    let unit_col = texts.iter().copied().find(|i| {
        Some(*i) != register
            && (heads.get(*i).is_some_and(|w| has(w, UNIT_HEAD, &[]))
                || table
                    .sample
                    .iter()
                    .all(|r| r.get(*i).is_none_or(|x| x.is_empty() || unit_cell(x).is_some())))
    });

    let decimal = ask.decimal.unwrap_or_else(|| {
        decimal_of(
            table
                .sample
                .iter()
                .flat_map(|r| values.iter().filter_map(|c| r.get(*c).map(String::as_str))),
            Some(table.sep),
        )
    });

    // Energy per interval or readings: as the request says, else as the
    // header says, else readings when a plain column's figures never fall
    // and dwarf their steps.
    let mut energy_named = !plain;
    match ask.kind {
        Some(k) => {
            kind = k;
            energy_named = true;
        }
        None if plain => {
            let series = by_register(table, &values, register, decimal, Kind::Reading);
            if looks_like_readings(&series) {
                kind = Kind::Reading;
            }
        }
        None => {}
    }
    a.energy_named = Some(energy_named);

    // The times.
    if start.is_none() && end.is_none() {
        let ends_at_midnight = generic.as_ref().is_some_and(|g| {
            g.cols().iter().any(|c| {
                table
                    .sample
                    .iter()
                    .any(|r| r.get(*c).is_some_and(|x| x.contains("24:00")))
            })
        });
        let times = ask.times.unwrap_or(if ends_at_midnight || kind == Kind::Reading {
            Times::End
        } else {
            Times::Start
        });
        match times {
            Times::Start => start = generic,
            Times::End => end = generic,
        }
    } else {
        // A guess put right: the one time column there is is the other end.
        match (ask.times, start.is_some(), end.is_some()) {
            (Some(Times::Start), false, true) => start = end.take(),
            (Some(Times::End), true, false) => end = start.take(),
            _ => {}
        }
    }
    if start.is_none() && end.is_none() {
        return Ok(problem(Problem::NoTime, a));
    }
    let day_first = match ask.dates {
        Some(d) => d == Dates::DayMonth,
        None => day_first_of(
            table
                .sample
                .iter()
                .flat_map(|r| time_cols.iter().filter_map(|c| r.get(*c).map(String::as_str))),
        ),
    };
    let mut plan = Plan {
        decimal,
        day_first,
        start,
        end,
        values,
        kind,
        register,
        unit_col,
        unit: Unit::KilowattHour,
        statistic: None,
    };

    // The interval: an interval's own length, else the usual step.
    let stamps = |s: &Option<Src>| -> Vec<i64> {
        s.as_ref().map_or_else(Vec::new, |s| {
            table
                .sample
                .iter()
                .filter_map(|r| s.stamp(r, decimal, day_first))
                .map(Stamp::ms)
                .collect()
        })
    };
    let interval = match (&plan.start, &plan.end) {
        (Some(s), Some(e)) => {
            let lens: Vec<i64> = table
                .sample
                .iter()
                .filter_map(|r| Some((s.stamp(r, decimal, day_first)?, e.stamp(r, decimal, day_first)?)))
                .map(|(s, e)| {
                    let d = e.ms() - s.ms();
                    if d <= 0 { d + DAY } else { d }
                })
                .collect();
            let mut by: BTreeMap<i64, u32> = BTreeMap::new();
            for l in lens {
                *by.entry(l).or_default() += 1;
            }
            by.iter().max_by(|x, y| x.1.cmp(y.1)).map(|(l, _)| *l)
        }
        (Some(_), None) => usual_step(&stamps(&plan.start)),
        (None, Some(_)) => usual_step(&stamps(&plan.end)),
        (None, None) => None,
    }
    .unwrap_or(HOUR);
    if interval > HOUR {
        return Ok(problem(Problem::IntervalTooLong, a));
    }
    a.interval_minutes = Some(minutes(interval));

    // The unit: the energy columns' headers', the unit column's, or a guess.
    let named = ask.unit.or_else(|| {
        let units: Vec<Option<Unit>> = plan
            .values
            .iter()
            .map(|c| heads.get(*c).and_then(|w| unit_of_words(w)))
            .collect();
        units
            .first()
            .copied()
            .flatten()
            .filter(|u| units.iter().all(|x| *x == Some(*u)))
    });
    let unit_named = named.is_some()
        || plan.unit_col.is_some_and(|c| {
            table
                .sample
                .iter()
                .any(|r| r.get(c).and_then(|x| unit_cell(x)).flatten().is_some())
        });
    plan.unit = match named {
        Some(u) => u,
        None if unit_named => plan
            .unit_col
            .and_then(|c| {
                table
                    .sample
                    .iter()
                    .find_map(|r| r.get(c).and_then(|x| unit_cell(x)).flatten())
            })
            .map_or(Unit::KilowattHour, unit_by),
        None => {
            // Each register's figures apart, of the rows counted.
            let series = by_register(table, &plan.values, plan.register, decimal, plan.kind);
            let per: Vec<f64> = match plan.kind {
                Kind::Interval => series.into_iter().flatten().collect(),
                Kind::Reading => series
                    .iter()
                    .flat_map(|v| {
                        v.windows(2).filter_map(|w| match w {
                            [x, y] => Some((y - x).abs()),
                            _ => None,
                        })
                    })
                    .collect(),
            };
            guess_unit(per, interval)
        }
    };

    a.decimal = Some(decimal);
    a.unit = Some(plan.unit);
    a.unit_named = Some(unit_named);
    a.energy = Some(plan.kind);
    a.times = Some(if plan.start.is_some() {
        Times::Start
    } else {
        Times::End
    });
    let mut cols = Vec::new();
    let at_or = |t: Use| {
        if plan.kind == Kind::Reading && plan.start.is_none() {
            Use::At
        } else {
            t
        }
    };
    for (s, u) in [(&plan.start, Use::Start), (&plan.end, at_or(Use::End))] {
        for c in s.iter().flat_map(Src::cols) {
            if !cols.iter().any(|x: &Column| x.index == u32::try_from(c + 1).ok()) {
                cols.push(column(c, table.name(c), u));
            }
        }
    }
    for c in &plan.values {
        let u = if plan.kind == Kind::Reading {
            Use::Reading
        } else {
            Use::Energy
        };
        cols.push(column(*c, table.name(*c), u));
    }
    if let Some(c) = plan.register {
        cols.push(column(c, table.name(c), Use::Register));
    }
    if let Some(c) = plan.unit_col {
        cols.push(column(c, table.name(c), Use::Unit));
    }
    cols.sort_by_key(|c| c.index);
    cols.truncate(MAX_COLUMNS);
    a.columns = cols;

    let mut sink = Sink::new(ask.zone, window, ask.max_w, interval);
    let registers = plan.run(table, &mut sink);
    if plan.register.is_some() {
        a.registers = Some(registers);
    }
    Ok(sink.finish(a, stored))
}

/// Home Assistant's statistics as CSV: its `statistics` table's rows, or
/// the Import Statistics integration's file.
fn ha_csv(table: &Table, ask: &Ask, window: Window, stored: &dyn Fn(i64) -> bool) -> Result<Read, Refused> {
    let mut a = table.answer_base();
    a.format = Some(FormatRead::HaStatistics);
    let Some(header) = table.header.as_ref() else {
        return Ok(problem(Problem::NoTime, a));
    };
    let col = |n: &str| header.iter().position(|x| x.trim().eq_ignore_ascii_case(n));
    // The table keeps UTC; the integration's file local times.
    let table_rows =
        col("metadata_id").is_some() || header.iter().any(|x| x.trim().to_lowercase().ends_with("_ts"));
    let start = if let Some(c) = col("start_ts") {
        Src::Epoch { col: c }
    } else if let Some(c) = col("start").or_else(|| col("datetime")) {
        Src::DateTime {
            col: c,
            utc: table_rows,
        }
    } else {
        return Ok(problem(Problem::NoTime, a));
    };
    if table.data_from.is_none() {
        return Ok(problem(Problem::Empty, a));
    }
    let (sid, mid) = (col("statistic_id"), col("metadata_id"));
    let unit_col = col("unit");
    // A row's statistic: its `statistic_id`, else its `metadata_id`; one
    // named by the request is its when either says so.
    let key_of = |f: &[String]| -> Option<String> {
        [sid, mid]
            .into_iter()
            .flatten()
            .find_map(|c| f.get(c).filter(|x| !x.is_empty()))
            .map(|x| cut_id(x))
    };
    let matches = |f: &[String], want: &str| {
        [sid, mid]
            .into_iter()
            .flatten()
            .any(|c| f.get(c).is_some_and(|x| cut_id(x) == want))
    };

    // Which statistic, across the whole file.
    let mut ids: Vec<(String, Option<String>)> = Vec::new();
    let (mut first, mut several, mut found) = (None::<String>, false, false);
    let mut f = Vec::new();
    for (_, line) in table.rows() {
        split_into(line, table.sep, &mut f);
        if let Some(k) = key_of(&f) {
            match &first {
                None => first = Some(k.clone()),
                Some(x) if *x != k => several = true,
                _ => {}
            }
            if ids.len() < OFFERED && !ids.iter().any(|(x, _)| *x == k) {
                let unit = unit_col.and_then(|c| f.get(c)).filter(|u| !u.is_empty()).cloned();
                ids.push((k, unit));
            }
        }
        if let Some(want) = ask.statistic {
            found |= matches(&f, want);
        }
    }
    let want = match ask.statistic {
        Some(s) if !found => {
            return Err(Refused::Invalid {
                field: "/statistic",
                message: format!("the file has no statistic {s:?}"),
            });
        }
        Some(s) => Some(s.to_owned()),
        None if several => {
            a.statistics = offered(ids.into_iter());
            return Ok(problem(Problem::SeveralStatistics, a));
        }
        None => None,
    };

    // Its first rows, wherever they are in the file: its figure, decimal
    // mark, interval and unit are its own.
    let mut rows_of: Vec<Vec<String>> = Vec::new();
    for (_, line) in table.rows() {
        if rows_of.len() >= SAMPLE_LINES {
            break;
        }
        split_into(line, table.sep, &mut f);
        if f.iter().any(|x| !x.is_empty()) && want.as_deref().is_none_or(|w| matches(&f, w)) {
            rows_of.push(f.clone());
        }
    }
    let chosen = rows_of.first().and_then(|r| key_of(r)).or(first);

    let filled = |c: usize| rows_of.iter().any(|r| r.get(c).is_some_and(|x| !x.is_empty()));
    let (value, kind) = match ask.column {
        Some(name) => {
            let v = named_columns(table, name)?;
            let delta = v.iter().all(|i| {
                header
                    .get(*i)
                    .is_some_and(|h| h.trim().eq_ignore_ascii_case("delta"))
            });
            (
                v,
                ask.kind
                    .unwrap_or(if delta { Kind::Interval } else { Kind::Reading }),
            )
        }
        None => match (
            ask.kind,
            col("delta").filter(|c| filled(*c)),
            col("sum").filter(|c| filled(*c)),
            col("state").filter(|c| filled(*c)),
        ) {
            (Some(Kind::Interval) | None, Some(d), _, _) => (vec![d], Kind::Interval),
            (Some(Kind::Reading) | None, _, Some(s), _) => (vec![s], Kind::Reading),
            (Some(Kind::Reading) | None, _, None, Some(s)) => (vec![s], Kind::Reading),
            _ => return Ok(problem(Problem::NoEnergy, a)),
        },
    };
    let decimal = ask.decimal.unwrap_or_else(|| {
        decimal_of(
            rows_of
                .iter()
                .flat_map(|r| value.iter().filter_map(|c| r.get(*c).map(String::as_str))),
            Some(table.sep),
        )
    });
    let day_first = match ask.dates {
        Some(d) => d == Dates::DayMonth,
        None => day_first_of(rows_of.iter().flat_map(|r| {
            start
                .cols()
                .into_iter()
                .filter_map(|c| r.get(c).map(String::as_str))
        })),
    };
    let times: Vec<i64> = rows_of
        .iter()
        .filter_map(|r| start.stamp(r, decimal, day_first))
        .map(Stamp::ms)
        .collect();
    let interval = usual_step(&times).unwrap_or(HOUR);
    if interval > HOUR {
        return Ok(problem(Problem::IntervalTooLong, a));
    }
    a.interval_minutes = Some(minutes(interval));
    let file_unit = unit_col.and_then(|c| {
        rows_of
            .iter()
            .find_map(|r| r.get(c).and_then(|x| unit_cell(x)).flatten())
    });
    let mut plan = Plan {
        decimal,
        day_first,
        start: Some(start),
        end: None,
        values: value,
        kind,
        register: None,
        unit_col,
        unit: Unit::KilowattHour,
        statistic: want.map(|w| ([sid, mid].into_iter().flatten().collect(), w)),
    };
    plan.unit = match (ask.unit, file_unit) {
        (Some(u), _) => u,
        (None, Some(f)) => unit_by(f),
        (None, None) => {
            let figures: Vec<f64> = rows_of.iter().filter_map(|r| plan.value(r)).collect();
            let per = match kind {
                Kind::Interval => figures,
                Kind::Reading => figures
                    .windows(2)
                    .filter_map(|w| match w {
                        [x, y] => Some((y - x).abs()),
                        _ => None,
                    })
                    .collect(),
            };
            guess_unit(per, interval)
        }
    };
    a.decimal = Some(decimal);
    a.unit = Some(plan.unit);
    a.unit_named = Some(ask.unit.is_some() || file_unit.is_some());
    a.energy = Some(kind);
    a.energy_named = Some(true);
    a.times = Some(Times::Start);
    a.statistic = chosen;
    let mut cols = Vec::new();
    for c in [sid, mid].into_iter().flatten() {
        cols.push(column(c, table.name(c), Use::Statistic));
    }
    for c in plan.start.iter().flat_map(Src::cols) {
        cols.push(column(c, table.name(c), Use::Start));
    }
    for c in &plan.values {
        let u = if kind == Kind::Reading {
            Use::Reading
        } else {
            Use::Energy
        };
        cols.push(column(*c, table.name(*c), u));
    }
    if let Some(c) = unit_col {
        cols.push(column(c, table.name(c), Use::Unit));
    }
    cols.sort_by_key(|c| c.index);
    a.columns = cols;
    let mut sink = Sink::new(ask.zone, window, ask.max_w, interval);
    sink.cycles = kind == Kind::Reading
        && plan.values.iter().all(|c| {
            header
                .get(*c)
                .is_some_and(|h| h.trim().eq_ignore_ascii_case("state"))
        });
    plan.run(table, &mut sink);
    Ok(sink.finish(a, stored))
}

// --- JSON -------------------------------------------------------------------

mod json {
    use std::fmt;

    use serde::Deserialize;
    use serde::de::{self, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};

    use super::*;

    /// A number, or a string of one.
    #[derive(Debug, Clone, Deserialize)]
    #[serde(untagged)]
    pub(super) enum JVal {
        N(f64),
        S(String),
    }

    impl JVal {
        fn f64(&self) -> Option<f64> {
            match self {
                JVal::N(x) => Some(*x),
                JVal::S(s) => number(s, Decimal::Point),
            }
        }
        fn id(&self) -> String {
            match self {
                JVal::N(x) if x.fract() == 0.0 && x.abs() < 1e15 => format!("{}", *x as i64),
                JVal::N(x) => format!("{x}"),
                JVal::S(s) => cut_id(s),
            }
        }
    }

    /// A row of Home Assistant's statistics, as its table or the Import
    /// Statistics integration writes it.
    #[derive(Debug, Default, Deserialize)]
    #[serde(default)]
    pub(super) struct JRow {
        start_ts: Option<JVal>,
        start: Option<JVal>,
        datetime: Option<JVal>,
        sum: Option<JVal>,
        state: Option<JVal>,
        delta: Option<JVal>,
        metadata_id: Option<JVal>,
        statistic_id: Option<JVal>,
        unit: Option<String>,
    }

    impl JRow {
        /// Its statistic in an array of the table's rows.
        fn id(&self) -> Option<String> {
            self.statistic_id
                .as_ref()
                .or(self.metadata_id.as_ref())
                .map(JVal::id)
        }
        /// Whether it is the statistic `want`, by its `statistic_id` or its
        /// `metadata_id`.
        fn is(&self, want: &str) -> bool {
            [&self.statistic_id, &self.metadata_id]
                .into_iter()
                .flatten()
                .any(|v| v.id() == want)
        }
        /// Its start: `start_ts`, `start` (UTC in the table's rows) or
        /// `datetime` (local).
        fn stamp(&self, table: bool, day_first: bool) -> Option<Stamp> {
            if let Some(t) = &self.start_ts {
                return epoch(t.f64()?);
            }
            for (v, utc) in [(&self.start, table), (&self.datetime, false)] {
                match v {
                    Some(JVal::N(x)) => return epoch(*x),
                    Some(JVal::S(s)) => return parse_datetime(s.trim(), utc, day_first),
                    None => {}
                }
            }
            None
        }
    }

    /// Each row of a list, with its number from 1 and its entity's.
    struct Rows<'f, F> {
        f: &'f mut F,
        entity: u32,
    }

    impl<'de, F: FnMut(u32, u32, JRow)> DeserializeSeed<'de> for Rows<'_, F> {
        type Value = ();
        fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
            d.deserialize_seq(self)
        }
    }

    impl<'de, F: FnMut(u32, u32, JRow)> Visitor<'de> for Rows<'_, F> {
        type Value = ();
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a list of statistics rows")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
            let mut i = 0u32;
            while let Some(r) = seq.next_element::<JRow>()? {
                i = i.saturating_add(1);
                (self.f)(i, self.entity, r);
            }
            Ok(())
        }
    }

    /// The Import Statistics integration's document: its zone and its
    /// entities, each with its id, unit and values.
    struct Doc<'f, F> {
        f: &'f mut F,
        zone: &'f mut Option<String>,
        entities: &'f mut Vec<(String, Option<String>)>,
        saw: &'f mut bool,
    }

    impl<'de, F: FnMut(u32, u32, JRow)> DeserializeSeed<'de> for Doc<'_, F> {
        type Value = ();
        fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
            d.deserialize_map(self)
        }
    }

    impl<'de, F: FnMut(u32, u32, JRow)> Visitor<'de> for Doc<'_, F> {
        type Value = ();
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("an object of entities")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
            while let Some(k) = map.next_key::<String>()? {
                match k.as_str() {
                    "timezone_identifier" => *self.zone = map.next_value::<Option<String>>()?,
                    "entities" => {
                        *self.saw = true;
                        map.next_value_seed(Entities {
                            f: &mut *self.f,
                            entities: &mut *self.entities,
                        })?;
                    }
                    _ => {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
            }
            Ok(())
        }
    }

    struct Entities<'f, F> {
        f: &'f mut F,
        entities: &'f mut Vec<(String, Option<String>)>,
    }

    impl<'de, F: FnMut(u32, u32, JRow)> DeserializeSeed<'de> for Entities<'_, F> {
        type Value = ();
        fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
            d.deserialize_seq(self)
        }
    }

    impl<'de, F: FnMut(u32, u32, JRow)> Visitor<'de> for Entities<'_, F> {
        type Value = ();
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a list of entities")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
            loop {
                let entity = u32::try_from(self.entities.len()).unwrap_or(u32::MAX);
                let seed = Entity {
                    f: &mut *self.f,
                    entity,
                };
                match seq.next_element_seed(seed)? {
                    Some(e) => self.entities.push(e),
                    None => return Ok(()),
                }
            }
        }
    }

    struct Entity<'f, F> {
        f: &'f mut F,
        entity: u32,
    }

    impl<'de, F: FnMut(u32, u32, JRow)> DeserializeSeed<'de> for Entity<'_, F> {
        type Value = (String, Option<String>);
        fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            d.deserialize_map(self)
        }
    }

    impl<'de, F: FnMut(u32, u32, JRow)> Visitor<'de> for Entity<'_, F> {
        type Value = (String, Option<String>);
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("an entity")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let (mut id, mut unit) = (String::new(), None);
            while let Some(k) = map.next_key::<String>()? {
                match k.as_str() {
                    "id" => id = map.next_value()?,
                    "unit" => unit = map.next_value()?,
                    "values" => map.next_value_seed(Rows {
                        f: &mut *self.f,
                        entity: self.entity,
                    })?,
                    _ => {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
            }
            Ok((id, unit))
        }
    }

    /// The key of the statistic the request names among a JSON body's
    /// first rows.
    const WANTED: &str = "=";

    /// A statistic's first rows: their starts and figures.
    type First = (Option<Stamp>, Option<f64>);

    /// What a JSON body holds.
    #[derive(Default)]
    struct Shape {
        doc: bool,
        zone: Option<String>,
        entities: Vec<(String, Option<String>)>,
        saw: bool,
    }

    /// Every row of the body to `f`, and its shape; none when it is neither
    /// a list nor an object.
    fn walk(body: &[u8], f: &mut dyn FnMut(u32, u32, JRow)) -> Result<Option<Shape>, Refused> {
        let mut shape = Shape::default();
        let first = body
            .iter()
            .skip_while(|b| b.is_ascii_whitespace() || **b == 0xEF || **b == 0xBB || **b == 0xBF)
            .copied()
            .next();
        let body = body.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(body);
        let mut de = serde_json::Deserializer::from_slice(body);
        let mut g = |i: u32, e: u32, r: JRow| f(i, e, r);
        let done = match first {
            Some(b'[') => Rows { f: &mut g, entity: 0 }.deserialize(&mut de),
            Some(b'{') => {
                shape.doc = true;
                Doc {
                    f: &mut g,
                    zone: &mut shape.zone,
                    entities: &mut shape.entities,
                    saw: &mut shape.saw,
                }
                .deserialize(&mut de)
            }
            _ => return Ok(None),
        };
        done.and_then(|()| de.end())
            .map_err(|e| Refused::BadRequest(format!("the body is not JSON of statistics: {e}")))?;
        if shape.doc && !shape.saw {
            return Ok(None);
        }
        Ok(Some(shape))
    }

    pub(super) fn read(
        body: &[u8],
        ask: &Ask,
        window: Window,
        stored: &dyn Fn(i64) -> bool,
    ) -> Result<Read, Refused> {
        let mut a = EnergyImport {
            format: Some(FormatRead::HaStatistics),
            decimal: Some(Decimal::Point),
            ..EnergyImport::default()
        };
        // First: the statistics in it, and the figures and first rows of the
        // one asked for (by its `statistic_id` or `metadata_id`, matched as
        // the rows pass) or of each entity of the Import Statistics document
        // (`#<n>`, named once every entity is read), wherever they are.
        let want = ask.statistic;
        let day_first = ask.dates != Some(Dates::MonthDay);
        let mut ids: Vec<String> = Vec::new();
        let (mut first, mut several, mut found) = (None::<String>, false, false);
        let mut firsts: BTreeMap<String, Vec<First>> = BTreeMap::new();
        let mut figures: BTreeMap<String, [bool; 4]> = BTreeMap::new();
        let mut first_pass = |_: u32, e: u32, r: JRow| {
            let key = r.id().unwrap_or_else(|| format!("#{e}"));
            match &first {
                None => first = Some(key.clone()),
                Some(x) if *x != key => several = true,
                _ => {}
            }
            if ids.len() < OFFERED && !ids.contains(&key) {
                ids.push(key.clone());
            }
            let k = match want {
                Some(w) if r.id().is_some() => {
                    if !r.is(w) {
                        return;
                    }
                    found = true;
                    WANTED.to_owned()
                }
                _ => key,
            };
            let st = r.stamp(true, day_first);
            let has = figures.entry(k.clone()).or_default();
            has[0] |= r.delta.is_some();
            has[1] |= r.sum.is_some();
            has[2] |= r.state.is_some();
            has[3] |= st.is_some();
            let rows = firsts.entry(k).or_default();
            if rows.len() < SAMPLE_LINES {
                let v = r.delta.as_ref().or(r.sum.as_ref()).or(r.state.as_ref());
                rows.push((st, v.and_then(JVal::f64)));
            }
        };
        let Some(shape) = walk(body, &mut first_pass)? else {
            return Ok(problem(Problem::UnknownFormat, a));
        };
        let entity = |id: &str| -> Option<&(String, Option<String>)> {
            id.strip_prefix('#')
                .and_then(|e| e.parse::<usize>().ok())
                .and_then(|e| shape.entities.get(e))
        };
        let name_of = |id: &str| -> String { entity(id).map_or_else(|| id.to_owned(), |(n, _)| cut_id(n)) };
        if first.is_none() {
            return Ok(problem(Problem::Empty, a));
        }
        let chosen: String = match want {
            Some(_) if found => WANTED.to_owned(),
            Some(w) => match shape.entities.iter().position(|(n, _)| cut_id(n) == w) {
                Some(e) if shape.doc => format!("#{e}"),
                _ => {
                    return Err(Refused::Invalid {
                        field: "/statistic",
                        message: format!("the file has no statistic {w:?}"),
                    });
                }
            },
            None if several => {
                a.statistics = offered(
                    ids.iter()
                        .map(|id| (name_of(id), entity(id).and_then(|(_, u)| u.clone()))),
                );
                return Ok(problem(Problem::SeveralStatistics, a));
            }
            None => first.clone().unwrap_or_default(),
        };
        let [delta, sum, state, time] = figures.get(&chosen).copied().unwrap_or_default();
        if !time {
            return Ok(problem(Problem::NoTime, a));
        }
        let kind = match ask.column.map(str::trim) {
            Some("delta") => (ask.kind.unwrap_or(Kind::Interval), "delta"),
            Some("sum") => (ask.kind.unwrap_or(Kind::Reading), "sum"),
            Some("state") => (ask.kind.unwrap_or(Kind::Reading), "state"),
            Some(other) => {
                return Err(Refused::Invalid {
                    field: "/column",
                    message: format!(
                        "Home Assistant's statistics have no figure {other:?}: delta, sum or state"
                    ),
                });
            }
            None => match (ask.kind, delta, sum, state) {
                (Some(Kind::Interval) | None, true, _, _) => (Kind::Interval, "delta"),
                (Some(Kind::Reading) | None, _, true, _) => (Kind::Reading, "sum"),
                (Some(Kind::Reading) | None, _, false, true) => (Kind::Reading, "state"),
                _ => return Ok(problem(Problem::NoEnergy, a)),
            },
        };
        // The zone of local times: the request's, else the document's own.
        let own = (!ask.zone_given)
            .then(|| shape.zone.as_deref().and_then(TimeZone::named))
            .flatten();
        let zone = own.as_ref().unwrap_or(ask.zone);
        let sample = firsts.get(&chosen).cloned().unwrap_or_default();
        let times: Vec<i64> = sample.iter().filter_map(|(t, _)| t.map(Stamp::ms)).collect();
        let interval = usual_step(&times).unwrap_or(HOUR);
        if interval > HOUR {
            return Ok(problem(Problem::IntervalTooLong, a));
        }
        a.interval_minutes = Some(minutes(interval));
        let entity_unit = entity(&chosen)
            .and_then(|(_, u)| u.as_deref())
            .and_then(unit_cell)
            .flatten();
        let unit = match (ask.unit, entity_unit) {
            (Some(u), _) => u,
            (None, Some(f)) => unit_by(f),
            (None, None) => {
                let figures: Vec<f64> = sample.iter().filter_map(|(_, v)| *v).collect();
                let per = match kind.0 {
                    Kind::Interval => figures,
                    Kind::Reading => figures
                        .windows(2)
                        .filter_map(|w| match w {
                            [x, y] => Some((y - x).abs()),
                            _ => None,
                        })
                        .collect(),
                };
                guess_unit(per, interval)
            }
        };
        let mut unit_named = ask.unit.is_some() || entity_unit.is_some();
        a.unit = Some(unit);
        a.energy = Some(kind.0);
        a.energy_named = Some(true);
        a.times = Some(Times::Start);
        a.statistic = if chosen == WANTED {
            want.map(str::to_owned)
        } else {
            (shape.doc || !chosen.starts_with('#')).then(|| name_of(&chosen))
        };
        let time_key = if shape.doc { "datetime" } else { "start_ts" };
        a.columns = vec![
            Column {
                index: None,
                name: time_key.into(),
                use_: Use::Start,
            },
            Column {
                index: None,
                name: kind.1.into(),
                use_: if kind.0 == Kind::Reading {
                    Use::Reading
                } else {
                    Use::Energy
                },
            },
        ];
        if shape.doc && shape.entities.len() > 1 || !shape.doc && !chosen.starts_with('#') {
            // A statistic named by the request, or one of several entities.
            a.columns.insert(
                0,
                Column {
                    index: None,
                    name: if shape.doc { "id" } else { "metadata_id" }.into(),
                    use_: Use::Statistic,
                },
            );
        }

        // Then every row of it.
        let mut sink = Sink::new(zone, window, ask.max_w, interval);
        sink.cycles = kind == (Kind::Reading, "state");
        let table = !shape.doc;
        let mut second = |i: u32, e: u32, r: JRow| {
            let mine = match want {
                Some(w) if chosen == WANTED => r.is(w),
                _ => r.id().unwrap_or_else(|| format!("#{e}")) == chosen,
            };
            if !mine {
                sink.other();
                return;
            }
            let factor = match r.unit.as_deref().map(unit_cell) {
                Some(Some(Some(f))) => {
                    unit_named = true;
                    f
                }
                Some(Some(None)) => return sink.other(),
                _ => unit.wh(),
            };
            let Some(st) = r.stamp(table, day_first) else {
                return sink.refuse(i, Why::Time);
            };
            let v = match kind.1 {
                "delta" => r.delta.as_ref(),
                "sum" => r.sum.as_ref(),
                _ => r.state.as_ref(),
            };
            let Some(v) = v.and_then(JVal::f64) else {
                return sink.refuse(i, Why::Number);
            };
            match kind.0 {
                Kind::Interval => sink.interval_row(i, 0, Some(st), None, v * factor, false),
                Kind::Reading => sink.reading_row(i, 0, Some(st), None, v * factor),
            }
        };
        walk(body, &mut second)?;
        a.unit_named = Some(unit_named);
        Ok(sink.finish(a, stored))
    }
}

#[cfg(test)]
mod tests;
