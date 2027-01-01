//! A country's compiled document (`holidays.schema.json`), read and held to
//! the contract's rules and limits whatever made it: a document that breaks
//! one is refused whole. What a home does not know it passes over: a field,
//! and a day whose rule or kind is of a later format.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Deserialize;

use crate::engine::parse_date;
use crate::{Date, Kind, MAX_DOCUMENT_BYTES, Names, Part};

/// Why a document is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem(pub String);

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn problem(msg: impl Into<String>) -> Problem {
    Problem(msg.into())
}

const MAX_AREAS: usize = 2000;
const MAX_DAYS: usize = 5000;
const MAX_DAY_AREAS: usize = 200;
const MAX_MOVES: usize = 8;
const MAX_DATES: usize = 300;
const MAX_TRANSFERS: usize = 1000;
const MAX_SUSPENDED: usize = 20;
const MAX_PERIODS: usize = 5000;
const MAX_SOURCES: usize = 2000;

#[derive(Deserialize)]
struct Raw {
    format: u32,
    kind: String,
    country: String,
    updated: String,
    source: RawSource,
    licence: String,
    #[serde(default)]
    notices: Vec<String>,
    languages: Vec<String>,
    #[serde(default)]
    days_off: Option<Vec<String>>,
    weekend: Option<Vec<u32>>,
    #[serde(default)]
    observed: Vec<RawObserved>,
    #[serde(default)]
    transfer_name: Option<Names>,
    #[serde(default)]
    sources: Vec<String>,
    areas: Vec<RawArea>,
    #[serde(default)]
    days: Vec<RawDay>,
    #[serde(default)]
    transfers: Vec<RawTransfer>,
    #[serde(default)]
    suspended: Vec<RawSuspended>,
    #[serde(default)]
    periods: Vec<RawPeriod>,
    #[serde(default)]
    ahead: Option<String>,
}

#[derive(Deserialize)]
struct RawSource {
    path: String,
    sha256: String,
}

#[derive(Deserialize)]
struct RawObserved {
    policy: String,
    since: Option<String>,
    until: Option<String>,
    name: Option<Names>,
}

#[derive(Deserialize)]
struct RawArea {
    id: String,
    #[serde(default)]
    aliases: Vec<String>,
    name: Option<Names>,
    #[serde(default)]
    group: bool,
    since: Option<String>,
    until: Option<String>,
    days_off: Option<Vec<String>>,
    weekend: Option<Vec<u32>>,
    source: Option<usize>,
}

#[derive(Deserialize, Default)]
struct RawRule {
    date: Option<(u32, u32)>,
    easter: Option<i64>,
    orthodox: Option<i64>,
    nth: Option<(u32, u32, i8)>,
    on_or_after: Option<(u32, u32, u32)>,
    on_or_before: Option<(u32, u32, u32)>,
    after: Option<String>,
    days: Option<i64>,
    table: Option<bool>,
}

#[derive(Deserialize, Default)]
struct RawIf {
    weekdays: Option<Vec<u32>>,
    easter: Option<(i64, i64)>,
    orthodox: Option<(i64, i64)>,
    date: Option<(u32, u32)>,
}

#[derive(Deserialize, Default)]
struct RawThen {
    days: Option<i64>,
    next: Option<u32>,
    previous: Option<u32>,
    none: Option<bool>,
}

#[derive(Deserialize)]
struct RawMove {
    #[serde(rename = "if")]
    when: RawIf,
    then: RawThen,
}

#[derive(Deserialize)]
struct RawPart {
    from: Option<String>,
    until: Option<String>,
}

#[derive(Deserialize)]
struct RawDay {
    id: String,
    rule: RawRule,
    #[serde(default)]
    moves: Vec<RawMove>,
    every: Option<(i64, i64)>,
    #[serde(default)]
    dates: BTreeMap<String, Option<String>>,
    #[serde(default)]
    estimated: Vec<i64>,
    areas: Vec<String>,
    except: Option<Vec<String>>,
    kind: String,
    who: Option<String>,
    part: Option<RawPart>,
    observed: Option<String>,
    since: Option<String>,
    until: Option<String>,
    name: Names,
    note: Option<Names>,
    source: Option<usize>,
}

#[derive(Deserialize)]
struct RawTransfer {
    off: Option<String>,
    work: Option<String>,
    areas: Vec<String>,
    source: Option<usize>,
}

#[derive(Deserialize)]
struct RawSuspended {
    from: String,
    until: Option<String>,
    areas: Vec<String>,
    kinds: Option<Vec<String>>,
    note: Option<Names>,
    source: Option<usize>,
}

#[derive(Deserialize)]
struct RawPeriod {
    from: String,
    until: String,
    areas: Vec<String>,
    kind: String,
    name: Names,
    #[serde(default)]
    estimated: bool,
    source: Option<usize>,
}

/// How a day off on a weekend moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    None,
    NextWorkday,
    SatFriSunMon,
    SunMon,
}

impl Policy {
    fn parse(s: &str) -> Option<Policy> {
        Some(match s {
            "none" => Policy::None,
            "next_workday" => Policy::NextWorkday,
            "sat_fri_sun_mon" => Policy::SatFriSunMon,
            "sun_mon" => Policy::SunMon,
            _ => return None,
        })
    }
}

/// How a rule finds its date in a year.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base {
    Date(u32, u32),
    Easter(i64),
    Orthodox(i64),
    /// Month, weekday, n (-1 the last).
    Nth(u32, u32, i8),
    OnOrAfter(u32, u32, u32),
    OnOrBefore(u32, u32, u32),
    /// Days from another day of the document, by its place in `days`.
    After(usize, i64),
    Table,
    /// A rule of a later format: the day has no date.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    Weekdays(u8),
    Easter(i64, i64),
    Orthodox(i64, i64),
    Date(u32, u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Then {
    Days(i64),
    Next(u32),
    Previous(u32),
    /// No day that year.
    None,
}

#[derive(Debug, Clone)]
pub struct Observed {
    pub policy: Policy,
    pub since: Option<Date>,
    pub until: Option<Date>,
    pub name: Option<Arc<Names>>,
}

#[derive(Debug, Clone)]
pub struct AreaDef {
    pub id: Arc<str>,
    pub aliases: Vec<String>,
    pub name: Option<Arc<Names>>,
    pub group: bool,
    pub since: Option<Date>,
    pub until: Option<Date>,
    pub days_off: Option<Vec<Kind>>,
    /// The area's own days of the week nobody works, 0 Sunday to 6 Saturday.
    pub weekend: Option<Vec<u32>>,
    pub source: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct DayDef {
    pub id: Arc<str>,
    pub base: Base,
    pub moves: Vec<(When, Then)>,
    pub every: Option<(i64, i64)>,
    /// Explicit dates by year; `None`: none that year.
    pub dates: Vec<(i64, Option<Date>)>,
    pub estimated: Vec<i64>,
    pub areas: Vec<Arc<str>>,
    /// Areas below one of `areas` that do not have the day.
    pub except: Vec<Arc<str>>,
    /// `None` for a kind of a later format: the day is passed over.
    pub kind: Option<Kind>,
    pub who: Option<Arc<str>>,
    pub part: Option<Part>,
    pub observed: Option<Policy>,
    pub since: Option<Date>,
    pub until: Option<Date>,
    pub name: Arc<Names>,
    pub note: Option<Arc<Names>>,
    pub source: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct Transfer {
    pub off: Option<Date>,
    pub work: Option<Date>,
    pub areas: Vec<Arc<str>>,
    pub source: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct Suspended {
    pub from: Date,
    pub until: Option<Date>,
    pub areas: Vec<Arc<str>>,
    pub kinds: Option<Vec<Kind>>,
    pub note: Option<Arc<Names>>,
    pub source: Option<usize>,
}

/// A stretch of days: school holidays.
#[derive(Debug, Clone)]
pub struct Period {
    pub from: Date,
    pub until: Date,
    pub areas: Vec<Arc<str>>,
    pub kind: Kind,
    pub name: Arc<Names>,
    pub estimated: bool,
    pub source: Option<usize>,
}

/// A country's holidays, read and checked.
#[derive(Debug, Clone)]
pub struct Document {
    pub school: bool,
    pub country: String,
    pub updated: Date,
    pub updated_text: String,
    pub source_path: String,
    pub source_sha256: String,
    pub licence: String,
    pub notices: Vec<String>,
    pub languages: Vec<String>,
    pub days_off: Vec<Kind>,
    /// The days of the week nobody works, 0 Sunday to 6 Saturday, where no
    /// area says otherwise.
    pub weekend: Vec<u32>,
    pub observed: Vec<Observed>,
    pub transfer_name: Option<Arc<Names>>,
    pub sources: Vec<Arc<str>>,
    pub areas: Vec<AreaDef>,
    pub days: Vec<DayDef>,
    pub transfers: Vec<Transfer>,
    pub suspended: Vec<Suspended>,
    pub periods: Vec<Period>,
    pub ahead: Option<Date>,
}

fn date(s: &str, field: &str) -> Result<Date, Problem> {
    parse_date(s).ok_or_else(|| problem(format!("{field}: {s} is no date")))
}

fn date_opt(s: Option<&String>, field: &str) -> Result<Option<Date>, Problem> {
    s.map(|s| date(s, field)).transpose()
}

fn time(s: &str) -> Option<u32> {
    let (h, m) = s.split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60 && s.len() == 5).then_some(h * 60 + m)
}

fn kinds(list: Option<&Vec<String>>, field: &str) -> Result<Option<Vec<Kind>>, Problem> {
    list.map(|l| {
        l.iter()
            .map(|k| Kind::parse(k).ok_or_else(|| problem(format!("{field}: {k} is no kind"))))
            .collect()
    })
    .transpose()
}

fn names(n: Names, field: &str) -> Result<Arc<Names>, Problem> {
    if n.is_empty()
        || n.len() > 40
        || n.iter()
            .any(|(k, v)| !(2..=3).contains(&k.len()) || v.is_empty() || v.chars().count() > 200)
    {
        return Err(problem(format!(
            "{field}: names are 1 to 40 languages of 1 to 200 characters"
        )));
    }
    Ok(Arc::new(n))
}

/// The weekend of a country whose data names none: Saturday and Sunday.
pub(crate) fn usual_weekend() -> Vec<u32> {
    vec![0, 6]
}

/// The days of the week of a weekend: one to three, each once.
fn weekend(days: Option<Vec<u32>>, field: &str) -> Result<Option<Vec<u32>>, Problem> {
    let Some(days) = days else { return Ok(None) };
    let twice = days
        .iter()
        .enumerate()
        .any(|(i, d)| days.iter().take(i).any(|x| x == d));
    if days.is_empty() || days.len() > 3 || twice || days.iter().any(|d| *d > 6) {
        return Err(problem(format!("{field}: 1 to 3 days of the week, each once")));
    }
    Ok(Some(days))
}

fn month_day(m: u32, d: u32) -> bool {
    (1..=12).contains(&m) && (1..=homesm_base::time::days_in_month(2000, m)).contains(&d)
}

/// Whether an area's id is of the form of the contract: the country, a
/// subdivision, and below it a code or a group.
pub fn is_area(id: &str, country: &str) -> bool {
    let (place, below) = match id.split_once(':') {
        Some((p, b)) => (p, Some(b)),
        None => (id, None),
    };
    let place_ok = place == country
        || place
            .strip_prefix(country)
            .and_then(|r| r.strip_prefix('-'))
            .is_some_and(|s| {
                (1..=3).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            });
    let below_ok = below.is_none_or(|b| {
        (1..=40).contains(&b.len())
            && b.bytes()
                .next()
                .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            && b.bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    });
    place_ok && below_ok
}

impl Document {
    /// Reads a compiled document. Refused whole when it breaks a rule or a
    /// limit of the contract.
    pub fn parse(json: &str) -> Result<Document, Problem> {
        if json.len() > MAX_DOCUMENT_BYTES {
            return Err(problem(format!(
                "is {} bytes; at most {MAX_DOCUMENT_BYTES}",
                json.len()
            )));
        }
        let raw: Raw =
            serde_json::from_str(json).map_err(|e| problem(format!("is no holidays document: {e}")))?;
        Document::from_raw(raw)
    }

    fn from_raw(raw: Raw) -> Result<Document, Problem> {
        if raw.format != 1 {
            return Err(problem(format!(
                "is format {}; this HomeSM reads format 1",
                raw.format
            )));
        }
        let school = match raw.kind.as_str() {
            "holidays" => false,
            "school_holidays" => true,
            k => return Err(problem(format!("is of the kind {k}"))),
        };
        let cc = raw.country;
        if cc.len() != 2 || !cc.bytes().all(|b| b.is_ascii_uppercase()) {
            return Err(problem("country is an ISO 3166-1 code"));
        }
        if raw.languages.is_empty() || raw.languages.len() > 8 {
            return Err(problem("languages are 1 to 8"));
        }
        if raw.areas.len() > MAX_AREAS
            || raw.days.len() > MAX_DAYS
            || raw.transfers.len() > MAX_TRANSFERS
            || raw.suspended.len() > MAX_SUSPENDED
            || raw.periods.len() > MAX_PERIODS
            || raw.sources.len() > MAX_SOURCES
            || raw.observed.len() > 10
            || raw.notices.len() > 8
        {
            return Err(problem("holds more than a limit of the contract allows"));
        }
        let nsources = raw.sources.len();
        let source = |s: Option<usize>, field: &str| -> Result<Option<usize>, Problem> {
            match s {
                Some(i) if i >= nsources => Err(problem(format!(
                    "{field}: names source {i}, which is not in sources"
                ))),
                s => Ok(s),
            }
        };
        let mut area_ids: Vec<Arc<str>> = Vec::new();
        let mut areas = Vec::with_capacity(raw.areas.len());
        for a in raw.areas {
            if !is_area(&a.id, &cc) || area_ids.iter().any(|x| **x == *a.id) {
                return Err(problem(format!("area {}: no area of {cc}, or twice", a.id)));
            }
            let id: Arc<str> = Arc::from(a.id.as_str());
            area_ids.push(id.clone());
            areas.push(AreaDef {
                id,
                aliases: a.aliases,
                name: a.name.map(|n| names(n, "area name")).transpose()?,
                group: a.group,
                since: date_opt(a.since.as_ref(), "area since")?,
                until: date_opt(a.until.as_ref(), "area until")?,
                days_off: kinds(a.days_off.as_ref(), "area days_off")?,
                weekend: weekend(a.weekend, "area weekend")?,
                source: source(a.source, "area")?,
            });
        }
        if !area_ids.iter().any(|a| **a == *cc) {
            let id: Arc<str> = Arc::from(cc.as_str());
            area_ids.insert(0, id.clone());
            areas.insert(
                0,
                AreaDef {
                    id,
                    aliases: Vec::new(),
                    name: None,
                    group: false,
                    since: None,
                    until: None,
                    days_off: None,
                    weekend: None,
                    source: None,
                },
            );
        }
        let area_list = |list: Vec<String>, field: &str| -> Result<Vec<Arc<str>>, Problem> {
            if list.is_empty() || list.len() > MAX_DAY_AREAS {
                return Err(problem(format!("{field}: 1 to {MAX_DAY_AREAS} areas")));
            }
            list.into_iter()
                .map(|a| {
                    area_ids
                        .iter()
                        .find(|x| ***x == *a)
                        .cloned()
                        .ok_or_else(|| problem(format!("{field}: {a} is no area of the document")))
                })
                .collect()
        };
        let ids: Vec<String> = raw.days.iter().map(|d| d.id.clone()).collect();
        let mut days = Vec::with_capacity(raw.days.len());
        for d in raw.days {
            let at = format!("day {}", d.id);
            let r = d.rule;
            let base = if let Some((m, dd)) = r.date {
                if !month_day(m, dd) {
                    return Err(problem(format!("{at}: {m}-{dd} is no date")));
                }
                Base::Date(m, dd)
            } else if let Some(n) = r.easter {
                Base::Easter(n)
            } else if let Some(n) = r.orthodox {
                Base::Orthodox(n)
            } else if let Some((m, wd, n)) = r.nth {
                if !(1..=12).contains(&m) || wd > 6 || !matches!(n, 1..=5 | -1) {
                    return Err(problem(format!("{at}: nth is [month, weekday, 1 to 5 or -1]")));
                }
                Base::Nth(m, wd, n)
            } else if let Some((m, dd, wd)) = r.on_or_after.or(r.on_or_before) {
                if !month_day(m, dd) || wd > 6 {
                    return Err(problem(format!(
                        "{at}: on or after/before is [month, day, weekday]"
                    )));
                }
                if r.on_or_after.is_some() {
                    Base::OnOrAfter(m, dd, wd)
                } else {
                    Base::OnOrBefore(m, dd, wd)
                }
            } else if let (Some(other), Some(n)) = (r.after.as_ref(), r.days) {
                let i = ids
                    .iter()
                    .position(|x| x == other)
                    .ok_or_else(|| problem(format!("{at}: names {other}, which is no day")))?;
                Base::After(i, n)
            } else if r.table == Some(true) {
                Base::Table
            } else {
                Base::Unknown
            };
            if d.moves.len() > MAX_MOVES || d.dates.len() > MAX_DATES || d.estimated.len() > MAX_DATES {
                return Err(problem(format!(
                    "{at}: more moves or dates than the contract allows"
                )));
            }
            let mut moves = Vec::with_capacity(d.moves.len());
            for m in d.moves {
                let when = if let Some(w) = m.when.weekdays {
                    if w.is_empty() || w.iter().any(|x| *x > 6) {
                        return Err(problem(format!("{at}: weekdays are 0 to 6")));
                    }
                    When::Weekdays(w.iter().fold(0u8, |acc, x| acc | (1 << x)))
                } else if let Some((a, b)) = m.when.easter {
                    When::Easter(a, b)
                } else if let Some((a, b)) = m.when.orthodox {
                    When::Orthodox(a, b)
                } else if let Some((mm, dd)) = m.when.date {
                    When::Date(mm, dd)
                } else {
                    return Err(problem(format!("{at}: a move with no condition")));
                };
                let then = if let Some(n) = m.then.days {
                    Then::Days(n)
                } else if let Some(w) = m.then.next.filter(|w| *w <= 6) {
                    Then::Next(w)
                } else if let Some(w) = m.then.previous.filter(|w| *w <= 6) {
                    Then::Previous(w)
                } else if m.then.none == Some(true) {
                    Then::None
                } else {
                    return Err(problem(format!("{at}: a move with no target")));
                };
                moves.push((when, then));
            }
            let mut dates = Vec::with_capacity(d.dates.len());
            for (y, v) in &d.dates {
                let year: i64 = y
                    .parse()
                    .map_err(|_| problem(format!("{at}: dates: {y} is no year")))?;
                let day = v.as_ref().map(|s| date(s, &at)).transpose()?;
                if day.is_some_and(|x| homesm_base::time::civil_from_days(x).0 != year) {
                    return Err(problem(format!(
                        "{at}: dates: the date of {y} is in another year"
                    )));
                }
                dates.push((year, day));
            }
            let part = match d.part {
                None => None,
                Some(RawPart {
                    from: Some(f),
                    until: None,
                }) => Some(Part::From(
                    time(&f).ok_or_else(|| problem(format!("{at}: part from {f}")))?,
                )),
                Some(RawPart {
                    from: None,
                    until: Some(u),
                }) => Some(Part::Until(
                    time(&u).ok_or_else(|| problem(format!("{at}: part until {u}")))?,
                )),
                Some(_) => return Err(problem(format!("{at}: part is from or until"))),
            };
            days.push(DayDef {
                id: Arc::from(d.id.as_str()),
                base,
                moves,
                every: d.every.filter(|(n, _)| (2..=100).contains(n)),
                dates,
                estimated: d.estimated,
                areas: area_list(d.areas, &at)?,
                except: match d.except {
                    Some(list) => area_list(list, &at)?,
                    None => Vec::new(),
                },
                kind: Kind::parse(&d.kind),
                who: d.who.map(|w| Arc::from(w.as_str())),
                part,
                observed: d
                    .observed
                    .as_deref()
                    .map(|p| Policy::parse(p).ok_or_else(|| problem(format!("{at}: observed {p}"))))
                    .transpose()?,
                since: date_opt(d.since.as_ref(), &at)?,
                until: date_opt(d.until.as_ref(), &at)?,
                name: names(d.name, &at)?,
                note: d.note.map(|n| names(n, &at)).transpose()?,
                source: source(d.source, &at)?,
            });
        }
        let observed = raw
            .observed
            .into_iter()
            .map(|o| {
                Ok(Observed {
                    policy: Policy::parse(&o.policy)
                        .ok_or_else(|| problem(format!("observed: {}", o.policy)))?,
                    since: date_opt(o.since.as_ref(), "observed since")?,
                    until: date_opt(o.until.as_ref(), "observed until")?,
                    name: o.name.map(|n| names(n, "observed name")).transpose()?,
                })
            })
            .collect::<Result<Vec<_>, Problem>>()?;
        let transfers = raw
            .transfers
            .into_iter()
            .map(|t| {
                Ok(Transfer {
                    off: date_opt(t.off.as_ref(), "transfer off")?,
                    work: date_opt(t.work.as_ref(), "transfer work")?,
                    areas: area_list(t.areas, "transfer")?,
                    source: source(t.source, "transfer")?,
                })
            })
            .collect::<Result<Vec<_>, Problem>>()?;
        let suspended = raw
            .suspended
            .into_iter()
            .map(|s| {
                Ok(Suspended {
                    from: date(&s.from, "suspended from")?,
                    until: date_opt(s.until.as_ref(), "suspended until")?,
                    areas: area_list(s.areas, "suspended")?,
                    kinds: kinds(s.kinds.as_ref(), "suspended kinds")?,
                    note: s.note.map(|n| names(n, "suspended note")).transpose()?,
                    source: source(s.source, "suspended")?,
                })
            })
            .collect::<Result<Vec<_>, Problem>>()?;
        let periods = raw
            .periods
            .into_iter()
            .map(|p| {
                let (from, until) = (date(&p.from, "period from")?, date(&p.until, "period until")?);
                if until < from {
                    return Err(problem("period: until is before from"));
                }
                Ok(Period {
                    from,
                    until,
                    areas: area_list(p.areas, "period")?,
                    kind: Kind::parse(&p.kind)
                        .ok_or_else(|| problem(format!("period: {} is no kind", p.kind)))?,
                    name: names(p.name, "period")?,
                    estimated: p.estimated,
                    source: source(p.source, "period")?,
                })
            })
            .collect::<Result<Vec<_>, Problem>>()?;
        let updated = date(&raw.updated, "updated")?;
        Ok(Document {
            school,
            updated,
            updated_text: raw.updated,
            source_path: raw.source.path,
            source_sha256: raw.source.sha256,
            licence: raw.licence,
            notices: raw.notices,
            languages: raw.languages,
            days_off: kinds(raw.days_off.as_ref(), "days_off")?.unwrap_or_else(|| vec![Kind::Public]),
            weekend: weekend(raw.weekend, "weekend")?.unwrap_or_else(usual_weekend),
            observed,
            transfer_name: raw.transfer_name.map(|n| names(n, "transfer_name")).transpose()?,
            sources: raw.sources.iter().map(|s| Arc::from(s.as_str())).collect(),
            areas,
            days,
            transfers,
            suspended,
            periods,
            ahead: date_opt(raw.ahead.as_ref(), "ahead")?,
            country: cc,
        })
    }

    /// The area of an id or an alias.
    pub fn area(&self, id: &str) -> Option<&AreaDef> {
        self.areas
            .iter()
            .find(|a| *a.id == *id)
            .or_else(|| self.areas.iter().find(|a| a.aliases.iter().any(|x| x == id)))
    }

    /// A source of the document by its place.
    pub fn source(&self, i: Option<usize>) -> Option<Arc<str>> {
        i.and_then(|i| self.sources.get(i)).cloned()
    }
}
