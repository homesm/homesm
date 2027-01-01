//! The holidays of a home (docs/contracts/holidays.md, "How a home uses it";
//! docs/contracts/api.md, "Workdays and holidays"). The data and its engine
//! are the crate `homesm-holidays`: every country's public holidays, and the
//! school holidays of those that publish them, built into the program. Here:
//! each home's holiday area and up to 4 more, a person's own area, the kinds
//! that count as days off for each, whether their school holidays count, the
//! household's own days, the reverse look-up that suggests an area, and the
//! API.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post, put};
use homesm_base::time::{civil_from_days, now_ms};
use homesm_holidays::{Area, Day, Document, Kind, SchoolPeriod, Store, name_in, school_between};
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Principal, R, St, ok};
use crate::core::{Core, lock};

mod zones;

/// The areas a home has besides its first one.
pub const MAX_MORE_AREAS: usize = 4;
/// The longest area code a setting holds (`US-FL:state-offices`).
pub const MAX_AREA_LEN: usize = 48;
/// The years the API answers for.
pub const FIRST_YEAR: i64 = 1990;
pub const LAST_YEAR: i64 = 2100;
/// The longest stretch `GET /holidays/school/{country}` answers for, in days,
/// and the most periods it gives.
pub const MAX_SCHOOL_DAYS: i64 = 400;
pub const MAX_SCHOOL_PERIODS: usize = 500;
/// A demo's household's own school holidays (demo/days.rs), in its data folder.
pub const DEMO_SCHOOL: &str = "demo-school-holidays.json";

/// The areas of a home or a person, the kinds that count as days off there
/// (`None`: the first area's defaults), and whether the areas' school
/// holidays are taken in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Setting {
    pub areas: Vec<String>,
    pub kinds: Option<Vec<String>>,
    pub school: bool,
}

/// A setting as a request gives it. A home's without `areas` is the country
/// of its time zone again, a person's without any is the home's.
#[derive(Deserialize)]
struct Asked {
    areas: Option<Vec<String>>,
    kinds: Option<Vec<String>>,
    #[serde(default)]
    school: bool,
}

impl Setting {
    fn kinds(&self) -> Option<Vec<Kind>> {
        self.kinds
            .as_ref()
            .map(|k| k.iter().filter_map(|x| Kind::parse(x)).collect())
    }
}

/// What the core holds of holidays: the data, and each home's and person's
/// setting, by (home, person); the home's own is under the person "".
pub struct Holidays {
    pub store: Store,
    settings: Mutex<HashMap<(String, String), Setting>>,
}

impl Holidays {
    /// The settings read from home.db, and a demo's own school holidays.
    pub fn new(settings: HashMap<(String, String), Setting>, data_dir: &Path) -> Holidays {
        let h = Holidays {
            store: Store::new(),
            settings: Mutex::new(settings),
        };
        if let Ok(text) = std::fs::read_to_string(data_dir.join(DEMO_SCHOOL)) {
            match Document::parse(&text) {
                Ok(doc) => h.store.set_school(doc),
                Err(e) => tracing::warn!("holidays: {DEMO_SCHOOL} is passed over: {}", e.0),
            }
        }
        h
    }

    /// The home's setting: its own, else the country its time zone is in.
    pub fn home(&self, home: &str, zone: &str) -> Setting {
        lock(&self.settings)
            .get(&(home.to_owned(), String::new()))
            .cloned()
            .unwrap_or_else(|| Setting {
                areas: country_of_zone(zone)
                    .map(|c| vec![c.to_owned()])
                    .unwrap_or_default(),
                ..Setting::default()
            })
    }

    /// A person's own setting in a home, if they set one.
    pub fn person(&self, home: &str, person: &str) -> Option<Setting> {
        lock(&self.settings)
            .get(&(home.to_owned(), person.to_owned()))
            .cloned()
    }

    /// The area whose days count for a person in a home (their own, else
    /// the home's first), with its kinds; `None` for a home with no area.
    pub fn area_of(&self, home: &str, person: Option<&str>, zone: &str) -> Option<Area> {
        let own = person
            .and_then(|p| self.person(home, p))
            .filter(|s| !s.areas.is_empty());
        let home_setting = self.home(home, zone);
        let s = own.as_ref().unwrap_or(&home_setting);
        let id = s.areas.first()?.clone();
        Some(Area {
            id,
            kinds: s
                .kinds()
                .or_else(|| if own.is_some() { None } else { home_setting.kinds() }),
        })
    }

    /// Every area of a home, the first one first, each with the home's kinds.
    pub fn home_areas(&self, home: &str, zone: &str) -> Vec<Area> {
        let s = self.home(home, zone);
        let kinds = s.kinds();
        s.areas
            .into_iter()
            .map(|id| Area {
                id,
                kinds: kinds.clone(),
            })
            .collect()
    }

    fn set(&self, home: &str, person: &str, s: Option<Setting>) {
        let key = (home.to_owned(), person.to_owned());
        let mut all = lock(&self.settings);
        match s {
            Some(s) => {
                all.insert(key, s);
            }
            None => {
                all.remove(&key);
            }
        }
    }

    /// The setting whose areas count for a person (their own, else the
    /// home's).
    pub(crate) fn setting_of(&self, home: &str, person: Option<&str>, zone: &str) -> Setting {
        person
            .and_then(|p| self.person(home, p))
            .filter(|s| !s.areas.is_empty())
            .unwrap_or_else(|| self.home(home, zone))
    }
}

/// The documents of a setting's areas that hold school holidays, each with
/// its area; none while the setting does not take them in.
fn school_docs<'a>(
    core: &Core,
    setting: &'a Setting,
) -> impl Iterator<Item = (&'a String, std::sync::Arc<Document>)> {
    setting
        .areas
        .iter()
        .filter(|_| setting.school)
        .filter_map(|a| Some((a, core.holidays.store.school_doc(a.get(..2)?)?)))
}

/// The school holidays of a person in a home (their own setting's areas,
/// else the home's) from one day to another, both counted, each period once:
/// those of each area of the setting and of the areas above it.
pub fn school_periods(
    core: &Core,
    home: &str,
    person: Option<&str>,
    from: i64,
    to: i64,
) -> Vec<SchoolPeriod> {
    let zone = core.home_time_zone(home).name.clone();
    let setting = core.holidays.setting_of(home, person, &zone);
    let mut out: Vec<SchoolPeriod> = Vec::new();
    for (a, doc) in school_docs(core, &setting) {
        for p in school_between(&doc, a, from, to) {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out.sort_by_key(|p| (p.from, p.until));
    out
}

/// The school holidays of a home's holiday layer from one day to another,
/// both counted (the person's own setting's areas, else the home's): each
/// period once, on the layer [`school_on_layers`] puts it on, with the
/// languages of its document, for its name.
pub fn school_layer(
    core: &Core,
    home: &str,
    person: Option<&str>,
    from: i64,
    to: i64,
) -> Vec<(String, SchoolPeriod, Vec<String>)> {
    let zone = core.home_time_zone(home).name.clone();
    let setting = core.holidays.setting_of(home, person, &zone);
    school_on_layers(core, &setting, from, to)
}

/// What the id of a region's own school layer ends in, after its area
/// (`holidays:DE-BY:school_holidays`, "School holidays · Bavaria"). An area
/// of the holiday data never has a `_` in its code, so it is never an
/// area's.
pub const SCHOOL_LAYER: &str = ":school_holidays";

/// The school holidays of a setting's areas from one day to another, both
/// counted, each period once with the layer that holds it (its area after
/// `holidays:`), the school layer: of the setting's areas that hold a
/// period, a school type of the school holidays (a group, DE-MV:bbs) comes
/// before a region, a deeper area before one above it, and the setting's
/// order decides the rest. An area the public holidays do not name (a
/// school type) holds them on its own layer; any other on a school layer
/// of its own ([`SCHOOL_LAYER`]), so that its own layer holds the public
/// days alone. So with DE-MV and DE-MV:bbs set, the region's Christmas
/// holidays are on the vocational schools' layer, and with DE-MV alone on
/// the region's own school layer; the region's layer holds the public days
/// alone either way. Takes no lock of the model: rules read it with the
/// model held.
pub fn school_on_layers(
    core: &Core,
    setting: &Setting,
    from: i64,
    to: i64,
) -> Vec<(String, SchoolPeriod, Vec<String>)> {
    let mut out: Vec<(String, SchoolPeriod, Vec<String>)> = Vec::new();
    // Each period's area's rank: a school type, then how deep.
    let mut ranks: Vec<(bool, usize)> = Vec::new();
    for (a, doc) in school_docs(core, setting) {
        let rank = (
            doc.area(a).is_some_and(|d| d.group),
            a.matches([':', '-']).count(),
        );
        for p in school_between(&doc, a, from, to) {
            match out.iter().position(|(_, q, _)| *q == p) {
                Some(i) if ranks.get(i).is_some_and(|r| rank > *r) => {
                    if let (Some(held), Some(r)) = (out.get_mut(i), ranks.get_mut(i)) {
                        held.0 = a.clone();
                        *r = rank;
                    }
                }
                Some(_) => {}
                None => {
                    out.push((a.clone(), p, doc.languages.clone()));
                    ranks.push(rank);
                }
            }
        }
    }
    // An area whose layer holds public days has its periods on its own
    // school layer; each area asked once.
    let mut public: Vec<(String, bool)> = Vec::new();
    for (area, _, _) in &mut out {
        let named = match public.iter().find(|(a, _)| a == area) {
            Some((_, n)) => *n,
            None => {
                let n = core
                    .holidays
                    .store
                    .country(area.get(..2).unwrap_or(""))
                    .is_some_and(|d| d.area(area).is_some());
                public.push((area.clone(), n));
                n
            }
        };
        if named {
            area.push_str(SCHOOL_LAYER);
        }
    }
    out.sort_by_key(|(_, p, _)| (p.from, p.until));
    out
}

/// The school layers of their own a setting's areas have
/// (`<area>:school_holidays`, without `holidays:`), in the setting's order:
/// each area whose own layer holds public days and that holds a period of
/// school holidays, in any year, that no school type of the setting takes.
/// None while the setting does not take school holidays in.
pub fn school_layer_ids(core: &Core, setting: &Setting) -> Vec<String> {
    let from = homesm_base::time::days_from_civil(FIRST_YEAR, 1, 1);
    let to = homesm_base::time::days_from_civil(LAST_YEAR, 12, 31);
    let held = school_on_layers(core, setting, from, to);
    setting
        .areas
        .iter()
        .map(|a| format!("{a}{SCHOOL_LAYER}"))
        .filter(|id| held.iter().any(|(l, _, _)| l == id))
        .collect()
}

/// Whether a day of a person (their own setting's areas, else the home's;
/// `zone` the home's) is in school holidays. It takes no lock of the
/// model: day types are worked out under it.
pub fn in_school_holidays(core: &Core, home: &str, person: Option<&str>, zone: &str, date: i64) -> bool {
    let setting = core.holidays.setting_of(home, person, zone);
    school_docs(core, &setting).any(|(a, doc)| !school_between(&doc, a, date, date).is_empty())
}

/// The school holidays a day of a person falls in, and whether they count as
/// a day off: when the setting's kinds (else its first area's defaults) hold
/// `school`. For the day type `school_holiday` (docs/contracts/rules.md).
pub fn school_day(core: &Core, home: &str, person: Option<&str>, date: i64) -> Option<(SchoolPeriod, bool)> {
    let period = school_periods(core, home, person, date, date)
        .into_iter()
        .last()?;
    let zone = core.home_time_zone(home).name.clone();
    let setting = core.holidays.setting_of(home, person, &zone);
    let kinds = setting.kinds().unwrap_or_else(|| {
        setting
            .areas
            .first()
            .and_then(|a| {
                core.holidays
                    .store
                    .peek(a.get(..2).unwrap_or(""))
                    .map(|d| homesm_holidays::default_kinds(&d, a))
            })
            .unwrap_or_default()
    });
    Some((period, kinds.contains(&Kind::School)))
}

/// Reads every home's and person's setting from home.db.
pub fn load(conn: &Connection) -> Result<HashMap<(String, String), Setting>, String> {
    let e = |e: rusqlite::Error| format!("home.db holiday_area: {e}");
    let mut stmt = conn
        .prepare("SELECT home, person, areas, kinds, school FROM holiday_area")
        .map_err(e)?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, bool>(4)?,
            ))
        })
        .map_err(e)?;
    let mut out = HashMap::new();
    for row in rows.flatten() {
        let (home, person, areas, kinds, school) = row;
        let areas: Vec<String> = serde_json::from_str(&areas).unwrap_or_default();
        let kinds: Option<Vec<String>> = kinds.and_then(|k| serde_json::from_str(&k).ok());
        out.insert((home, person), Setting { areas, kinds, school });
    }
    Ok(out)
}

/// A setting as a version in the record of changes (`holidays.changed`, the
/// change schema's `holidays`), by its subject: the home's id, or the home's
/// and a person's (`p_home/u_amy`); none while it has none of its own.
pub fn snap(conn: &Connection, subject: &str) -> Option<Json> {
    let (home, person) = subject.split_once('/').unwrap_or((subject, ""));
    let (areas, kinds, school) = conn
        .query_row(
            "SELECT areas, kinds, school FROM holiday_area WHERE home = ?1 AND person = ?2",
            params![home, person],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, bool>(2)?,
                ))
            },
        )
        .ok()?;
    let mut v =
        json!({ "format": 1, "areas": serde_json::from_str::<Json>(&areas).unwrap_or_else(|_| json!([])) });
    if let Some(k) = kinds.and_then(|k| serde_json::from_str::<Json>(&k).ok()) {
        v["kinds"] = k;
    }
    if school {
        v["school"] = json!(true);
    }
    Some(v)
}

/// The country a time zone is in, for a home's first area before anyone
/// chose one: the zones of the countries HomeSM has holidays for.
pub fn country_of_zone(zone: &str) -> Option<&'static str> {
    let at = zones::ZONES.binary_search_by(|(z, _)| (*z).cmp(zone)).ok()?;
    let (_, cc) = zones::ZONES.get(at)?;
    homesm_holidays::is_built_in(cc).then_some(cc)
}

/// The area's id in the data, by a code or an alias; `None` when the
/// country has no such area.
pub fn resolve(core: &Core, country: &str, code: &str) -> Option<String> {
    core.holidays.store.area_id(country, code)
}

/// Checks a setting: known areas, each once, kinds known; `most` areas at
/// most. An area after the first may be one of a country's school holidays (a
/// school type: DE-MV:bbs) where the setting takes them in; with `person`,
/// the second may only be such an area.
fn check(core: &Core, s: &Setting, most: usize, person: bool) -> Result<Setting, ApiError> {
    if s.areas.len() > most {
        return Err(ApiError::invalid("/areas", format!("at most {most} areas")));
    }
    let mut areas = Vec::new();
    for (i, a) in s.areas.iter().enumerate() {
        if a.len() > MAX_AREA_LEN {
            return Err(ApiError::invalid(format!("/areas/{i}"), "an area such as GB-SCT"));
        }
        let cc = a.get(..2).unwrap_or("");
        let public = if person && i > 0 {
            None
        } else {
            resolve(core, cc, a)
        };
        let school = || {
            (i > 0 && s.school)
                .then(|| core.holidays.store.school_area_id(cc, a))
                .flatten()
        };
        let id = public.or_else(school).ok_or_else(|| {
            ApiError::invalid(
                format!("/areas/{i}"),
                if person && i > 0 {
                    "a person's own setting holds one area, and after it, with school on, an area of its country's school holidays"
                } else {
                    "not an area HomeSM has holidays for: GET /holidays lists them"
                },
            )
        })?;
        if areas.contains(&id) {
            return Err(ApiError::invalid(format!("/areas/{i}"), "named twice"));
        }
        areas.push(id);
    }
    if let Some(k) = &s.kinds {
        for (i, x) in k.iter().enumerate() {
            if Kind::parse(x).is_none() || k[..i].contains(x) {
                return Err(ApiError::invalid(
                    format!("/kinds/{i}"),
                    "public, bank, government, school, optional, observance or local, each once",
                ));
            }
        }
    }
    if s.school && areas.is_empty() {
        return Err(ApiError::invalid(
            "/school",
            "the school holidays of an area: name one",
        ));
    }
    Ok(Setting {
        areas,
        kinds: s.kinds.clone(),
        school: s.school,
    })
}

fn reader(core: &Core, p: &Principal, headers: &HeaderMap, lang: Option<&str>) -> String {
    lang.filter(|l| (2..=35).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        .map(str::to_owned)
        .or_else(|| crate::api::language(core, p, headers))
        .unwrap_or_else(|| lock(&core.model).language_of(&p.person))
}

fn iso(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

/// A day as the API gives it.
pub fn day_json(d: &Day, lang: &str, languages: &[String]) -> Json {
    let mut o = serde_json::Map::new();
    o.insert("date".into(), json!(iso(d.date)));
    o.insert("id".into(), json!(&*d.id));
    o.insert("name".into(), json!(d.name_in(lang, languages)));
    o.insert("day_off".into(), json!(d.off));
    o.insert("kind".into(), json!(d.kind.as_str()));
    o.insert("area".into(), json!(&*d.area));
    if let Some(part) = d.part {
        let (k, t) = match part {
            homesm_holidays::Part::From(t) => ("from", t),
            homesm_holidays::Part::Until(t) => ("until", t),
        };
        o.insert(
            "part".into(),
            json!({ k: format!("{:02}:{:02}", t / 60, t % 60) }),
        );
    }
    if let Some(who) = &d.who {
        o.insert("who".into(), json!(&**who));
    }
    if d.suspended {
        o.insert("suspended".into(), json!(true));
    }
    if d.estimated {
        o.insert("estimated".into(), json!(true));
    }
    if let Some(from) = d.observed_from {
        o.insert("observed_from".into(), json!(iso(from)));
    }
    if let Some(note) = &d.note {
        o.insert("note".into(), json!(name_in(note, lang, languages)));
    }
    if let Some(src) = &d.source {
        o.insert("source".into(), json!(&**src));
    }
    Json::Object(o)
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/holidays", get(countries))
        .route("/holidays/settings", get(settings))
        .route("/holidays/settings/home", put(put_home))
        .route("/holidays/settings/me", put(put_me))
        .route("/holidays/settings/home/locate", post(locate))
        .route("/holidays/own.toml", get(own_toml))
        .route("/holidays/school/{country}", get(of_school))
        .route("/holidays/{country}", get(of_year))
}

#[derive(Deserialize)]
struct LangQuery {
    lang: Option<String>,
}

/// The countries whose holidays are known, each with its areas by ISO
/// 3166-2 and below it, and the older region codes as aliases; names in the
/// reader's language.
async fn countries(State(core): St, Auth(p): Auth, Query(q): Query<LangQuery>, headers: HeaderMap) -> R {
    let lang = reader(&core, &p, &headers, q.lang.as_deref());
    let days = |w: &[u32]| {
        w.iter()
            .filter_map(|d| crate::hours::DAY_NAMES.get(*d as usize))
            .collect::<Vec<_>>()
    };
    let school = homesm_holidays::school_summaries();
    let mut list = Vec::new();
    for c in homesm_holidays::summaries() {
        let cc = c.id;
        let named = |id: &str, name: Option<&homesm_holidays::Names>| {
            name.map_or_else(|| id.to_owned(), |n| name_in(n, &lang, &c.languages))
        };
        let name = c
            .areas
            .iter()
            .find(|a| a.id == cc)
            .map_or_else(|| cc.clone(), |a| named(&cc, a.name.as_ref()));
        let regions: Vec<Json> = c
            .areas
            .iter()
            .filter(|a| a.id != cc)
            .map(|a| {
                let mut r =
                    json!({ "id": a.id, "name": named(&a.id, a.name.as_ref()), "aliases": a.aliases });
                if a.group {
                    r["group"] = json!(true);
                }
                if let Some(w) = &a.weekend {
                    r["weekend"] = json!(days(w));
                }
                r
            })
            .collect();
        let mut entry = json!({
            "id": cc,
            "name": name,
            "weekend": days(&c.weekend),
            "regions": regions,
            "updated": c.updated,
        });
        if let Some(school) = school.iter().find(|s| s.id == cc) {
            let regions: Vec<Json> = school
                .areas
                .iter()
                .filter(|a| a.id != cc)
                .map(|a| {
                    let name = a
                        .name
                        .as_ref()
                        .map_or_else(|| a.id.clone(), |n| name_in(n, &lang, &school.languages));
                    let mut r = json!({ "id": a.id, "name": name });
                    if a.group {
                        r["group"] = json!(true);
                    }
                    r
                })
                .collect();
            entry["school"] = json!({ "updated": school.updated, "regions": regions });
            if let Some(ahead) = &school.ahead {
                entry["school"]["ahead"] = json!(ahead);
            }
        }
        list.push(entry);
    }
    ok(json!({ "countries": list }))
}

#[derive(Deserialize)]
struct YearQuery {
    year: Option<i64>,
    region: Option<String>,
    kinds: Option<String>,
    lang: Option<String>,
}

/// A country's holidays (of an area of it) in a year: this year's unless
/// asked; each day off by the area's defaults or by the kinds asked.
async fn of_year(
    State(core): St,
    Auth(p): Auth,
    UrlPath(country): UrlPath<String>,
    Query(q): Query<YearQuery>,
    headers: HeaderMap,
) -> R {
    let doc = core
        .holidays
        .store
        .peek(&country)
        .ok_or_else(|| ApiError::not_found("country"))?;
    let area = match q.region.as_deref() {
        None => country.clone(),
        Some(r) => core
            .holidays
            .store
            .area_id(&country, r)
            .ok_or_else(|| ApiError::invalid("region", "not an area of this country"))?,
    };
    let kinds = match q.kinds.as_deref() {
        None => None,
        Some(k) => Some(
            k.split(',')
                .filter(|x| !x.is_empty())
                .map(|x| {
                    Kind::parse(x).ok_or_else(|| {
                        ApiError::invalid(
                            "kinds",
                            "public, bank, government, school, optional, observance, local",
                        )
                    })
                })
                .collect::<Result<Vec<_>, _>>()?,
        ),
    };
    let tz = core.home_time_zone(&p.home);
    let y = q
        .year
        .unwrap_or_else(|| civil_from_days(tz.local_day(now_ms())).0);
    if !(FIRST_YEAR..=LAST_YEAR).contains(&y) {
        return Err(ApiError::invalid("year", "from 1990 to 2100"));
    }
    let lang = reader(&core, &p, &headers, q.lang.as_deref());
    let year = i32::try_from(y).unwrap_or(2026);
    let days: Vec<Json> = homesm_holidays::days_in(
        &doc,
        &Area {
            id: area.clone(),
            kinds,
        },
        year,
    )
    .iter()
    .map(|d| day_json(d, &lang, &doc.languages))
    .collect();
    ok(
        json!({ "country": doc.country, "region": q.region.map(|_| area), "year": y, "days": days, "updated": doc.updated_text }),
    )
}

#[derive(Deserialize)]
struct SchoolQuery {
    from: String,
    to: String,
    region: Option<String>,
    lang: Option<String>,
}

/// A country's school holidays from one day to another, of an area of them
/// when asked.
async fn of_school(
    State(core): St,
    Auth(p): Auth,
    UrlPath(country): UrlPath<String>,
    Query(q): Query<SchoolQuery>,
    headers: HeaderMap,
) -> R {
    let doc = core
        .holidays
        .store
        .peek_school(&country)
        .ok_or_else(|| ApiError::not_found("school holidays"))?;
    let day = |s: &str, at: &str| {
        homesm_holidays::parse_date(s).ok_or_else(|| ApiError::invalid(at, "a date: YYYY-MM-DD"))
    };
    let (from, to) = (day(&q.from, "from")?, day(&q.to, "to")?);
    if to < from || to - from >= MAX_SCHOOL_DAYS {
        return Err(ApiError::invalid(
            "to",
            format!("on or after from, at most {MAX_SCHOOL_DAYS} days"),
        ));
    }
    let area = match q.region.as_deref() {
        None => country.clone(),
        Some(r) => doc
            .area(r)
            .map(|a| a.id.to_string())
            .or_else(|| resolve(&core, &country, r))
            .ok_or_else(|| ApiError::invalid("region", "not an area of this country"))?,
    };
    let lang = reader(&core, &p, &headers, q.lang.as_deref());
    let periods: Vec<Json> = school_between(&doc, &area, from, to)
        .iter()
        .take(MAX_SCHOOL_PERIODS)
        .map(|s| {
            let mut o = json!({ "from": iso(s.from), "until": iso(s.until), "area": &*s.area, "name": s.name_in(&lang, &doc.languages) });
            if s.estimated {
                o["estimated"] = json!(true);
            }
            if let Some(src) = &s.source {
                o["source"] = json!(&**src);
            }
            o
        })
        .collect();
    let mut v = json!({
        "country": doc.country, "region": q.region.map(|_| area), "from": iso(from), "to": iso(to),
        "updated": doc.updated_text, "periods": periods,
    });
    if let Some(ahead) = doc.ahead {
        v["ahead"] = json!(iso(ahead));
    }
    ok(v)
}

/// A name as places are compared by: lower case, with no "Canton of" and
/// such before it.
fn plain(s: &str) -> String {
    let s = s.trim().to_lowercase();
    for lead in [
        "canton of ",
        "kanton ",
        "canton de ",
        "canton du ",
        "cantone ",
        "state of ",
        "land ",
    ] {
        if let Some(rest) = s.strip_prefix(lead) {
            return rest.to_owned();
        }
    }
    s
}

/// Whether an area's names match one of the place's names: the same, or the
/// area's ending in it ("City of Bath" for the town "Bath").
fn matches(names: Option<&homesm_holidays::Names>, wanted: &[String]) -> bool {
    names.is_some_and(|n| {
        n.values().map(|x| plain(x)).any(|x| {
            wanted
                .iter()
                .any(|w| !w.is_empty() && (x == *w || x.ends_with(&format!(" {w}"))))
        })
    })
}

/// The area HomeSM has holidays for that a place's names match: the deepest,
/// below the country its subdivision by the state's name, below that a
/// place by the county's or the town's.
pub fn suggest(doc: &Document, state: Option<&str>, county: Option<&str>, city: Option<&str>) -> String {
    let cc = doc.country.clone();
    let state: Vec<String> = state.map(plain).into_iter().collect();
    let below: Vec<String> = [county, city].into_iter().flatten().map(plain).collect();
    let Some(sub) = doc
        .areas
        .iter()
        .find(|a| !a.id.contains(':') && *a.id != *cc && !a.group && matches(a.name.as_deref(), &state))
    else {
        return cc;
    };
    let prefix = format!("{}:", sub.id);
    doc.areas
        .iter()
        .find(|a| a.id.starts_with(&prefix) && !a.group && matches(a.name.as_deref(), &below))
        .map_or_else(|| sub.id.to_string(), |a| a.id.to_string())
}

/// Suggests the home's area from one reverse look-up of its location, when
/// address search is on; nothing is kept (administrators).
async fn locate(State(core): St, Auth(p): Auth, headers: HeaderMap) -> R {
    if !p.is_admin() {
        return Err(ApiError::forbidden(
            "only an administrator sets the home's holidays",
        ));
    }
    let (_, search) = crate::maps::settings(&core);
    if !search {
        return Err(ApiError::forbidden(
            "address search is turned off in Settings › Home › Map",
        ));
    }
    let (lat, lon) = lock(&core.model)
        .location_of(&p.home)
        .ok_or_else(|| ApiError::conflict("the home has no location: set it in Settings › Home"))?;
    let lang = reader(&core, &p, &headers, None);
    let place = core.maps.reverse(lat, lon, &lang).await?;
    let text = |k: &str| place[k].as_str().map(str::to_owned);
    let cc = text("country_code")
        .map(|c| c.to_uppercase())
        .filter(|c| c.len() == 2);
    let Some(doc) = cc.as_deref().and_then(|c| core.holidays.store.peek(c)) else {
        return ok(json!({ "found": false, "place": place }));
    };
    let area = suggest(
        &doc,
        text("state").as_deref(),
        text("county").as_deref(),
        text("city").as_deref(),
    );
    let area_name = doc
        .area(&area)
        .and_then(|a| a.name.as_ref())
        .map_or_else(|| area.clone(), |n| name_in(n, &lang, &doc.languages));
    ok(json!({ "found": true, "country": doc.country, "area": area, "area_name": area_name, "place": place }))
}

fn setting_json(core: &Core, s: &Setting) -> Json {
    let defaults: Vec<&str> = s
        .areas
        .first()
        .and_then(|a| {
            core.holidays.store.peek(a.get(..2).unwrap_or("")).map(|doc| {
                homesm_holidays::default_kinds(&doc, a)
                    .iter()
                    .map(|k| k.as_str())
                    .collect()
            })
        })
        .unwrap_or_else(|| vec!["public"]);
    json!({ "areas": s.areas, "kinds": s.kinds, "school": s.school, "default_kinds": defaults })
}

/// The home's holiday areas and kinds, and the signed-in person's own.
async fn settings(State(core): St, Auth(p): Auth) -> R {
    let zone = core.home_time_zone(&p.home).name.clone();
    let home = core.holidays.home(&p.home, &zone);
    let me = core.holidays.person(&p.home, &p.person);
    ok(json!({
        "home": setting_json(&core, &home),
        "me": me.as_ref().map(|s| setting_json(&core, s)),
        "country_from_zone": country_of_zone(&zone),
        "max_more_areas": MAX_MORE_AREAS,
    }))
}

async fn store_setting(
    core: &Arc<Core>,
    p: &Principal,
    person: &str,
    s: Option<Setting>,
) -> Result<(), ApiError> {
    // The layers the home and each person saw before, for the rules and
    // the sets that name them.
    let before = {
        let who: Vec<String> = if person.is_empty() {
            let m = lock(&core.model);
            m.people
                .keys()
                .filter(|x| crate::calendars::edit::of_home(&m, &p.home, x))
                .cloned()
                .collect()
        } else {
            vec![person.to_owned()]
        };
        crate::calendars::api::LayersBefore::of(core, &p.home, who)
    };
    let (home, person2, by) = (p.home.clone(), person.to_owned(), p.person.clone());
    let doc = s.as_ref().map(|s| {
        (
            json!(s.areas).to_string(),
            s.kinds.as_ref().map(|k| json!(k).to_string()),
            s.school,
        )
    });
    let subject = if person.is_empty() {
        home.clone()
    } else {
        format!("{home}/{person}")
    };
    core.db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            let before = snap(&dbs.home, &subject);
            match doc {
                Some((areas, kinds, school)) => dbs
                    .home
                    .execute(
                        "INSERT INTO holiday_area (home, person, areas, kinds, school) VALUES (?1, ?2, ?3, ?4, ?5)
                         ON CONFLICT (home, person) DO UPDATE SET areas = ?3, kinds = ?4, school = ?5",
                        params![home, person2, areas, kinds, school],
                    )
                    .map_err(e)?,
                None => dbs
                    .home
                    .execute(
                        "DELETE FROM holiday_area WHERE home = ?1 AND person = ?2",
                        params![home, person2],
                    )
                    .map_err(e)?,
            };
            // The home's areas are undone like any change; a person's own,
            // and the home's first (none before: its time zone's country),
            // are recorded without versions.
            match before {
                Some(b) if person2.is_empty() => {
                    crate::changes::record(&dbs.home, Some(&by), "holidays.changed", &subject, Some(b))
                }
                _ => crate::db::record_change(
                    &dbs.home,
                    Some(&by),
                    "holidays.changed",
                    Some(&subject),
                    None,
                    None,
                ),
            }
        })
        .await
        .map_err(ApiError::internal)?;
    let zone = core.home_time_zone(&p.home).name.clone();
    let area_before = core.holidays.area_of(&p.home, None, &zone);
    core.holidays.set(&p.home, person, s);
    // A time-of-use tariff that takes public holidays as weekend days
    // prices the home's days by its area: those days are made again.
    if core.holidays.area_of(&p.home, None, &zone) != area_before {
        crate::energy::tariffs::holidays_changed(core, &p.home).await;
    }
    // The workday helpers and the day's values follow the new areas.
    crate::helpers::workday_changed(core);
    // The home's own areas decide the days its holiday-aware repeats skip.
    if person.is_empty() {
        crate::calendars::skips_moved(core, Some(std::slice::from_ref(&p.home))).await;
    }
    // Rules and saved sets follow a layer to its new area.
    crate::calendars::api::layers_moved(core, &p.home, before).await;
    Ok(())
}

/// Sets the home's areas, the first one first, its kinds and whether school
/// holidays are taken in (administrators). No area at all: no holidays;
/// `areas` left out: the country of the home's time zone again.
async fn put_home(State(core): St, Auth(p): Auth, axum::Json(s): axum::Json<Asked>) -> R {
    if !p.is_admin() {
        return Err(ApiError::forbidden(
            "only an administrator sets the home's holidays",
        ));
    }
    let s = match s.areas {
        Some(areas) => Some(check(
            &core,
            &Setting {
                areas,
                kinds: s.kinds,
                school: s.school,
            },
            1 + MAX_MORE_AREAS,
            false,
        )?),
        None => None,
    };
    store_setting(&core, &p, "", s).await?;
    // A tariff may price the home's holidays as weekends (energy/device.rs).
    crate::energy::device::touch_home(&core, &p.home);
    let zone = core.home_time_zone(&p.home).name.clone();
    ok(setting_json(&core, &core.holidays.home(&p.home, &zone)))
}

/// Sets the signed-in person's own area and kinds; nothing: the home's.
async fn put_me(State(core): St, Auth(p): Auth, axum::Json(s): axum::Json<Asked>) -> R {
    let s = Setting {
        areas: s.areas.unwrap_or_default(),
        kinds: s.kinds,
        school: s.school,
    };
    let s = check(&core, &s, 2, true)?;
    let empty = s.areas.is_empty() && s.kinds.is_none();
    let person = p.person.clone();
    store_setting(&core, &p, &person, (!empty).then(|| s.clone())).await?;
    ok(setting_json(&core, &s))
}

/// The household's own days (the workday helpers' days taken off) as a
/// holidays file's `[[day]]` entries, to keep or to correct their country's
/// file with (docs/contracts/holidays.md, "The source file").
async fn own_toml(State(core): St, Auth(p): Auth) -> R {
    let zone = core.home_time_zone(&p.home).name.clone();
    let area = core
        .holidays
        .home(&p.home, &zone)
        .areas
        .first()
        .cloned()
        .unwrap_or_default();
    let days = own_days(&core, &p.home);
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/toml; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"own-days.toml\"",
            ),
        ],
        own_days_toml(&area, &days),
    )
        .into_response())
}

/// The household's own days: each workday helper of the home's days taken
/// off, with the helper's name; in date order, each date once.
pub fn own_days(core: &Core, home: &str) -> Vec<(String, String)> {
    let all: Vec<(String, Vec<String>)> = lock(&core.helpers)
        .settings
        .iter()
        .filter(|(_, s)| s.kind == "workday")
        .map(|(id, s)| (id.clone(), s.days_off.clone().unwrap_or_default()))
        .collect();
    let m = lock(&core.model);
    let mut out: Vec<(String, String)> = Vec::new();
    for (id, days) in all {
        if m.device_home(&id) != Some(home) {
            continue;
        }
        let name = m.devices.get(&id).map(|d| d.name.clone()).unwrap_or_default();
        for d in days {
            if !out.iter().any(|(x, _)| *x == d) {
                out.push((d, name.clone()));
            }
        }
    }
    out.sort();
    out
}

/// The own days in the source file's format: one `[[day]]` a date, of the
/// kind `local`, in the home's first area.
pub fn own_days_toml(area: &str, days: &[(String, String)]) -> String {
    let q = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into());
    let mut out = String::from(
        "# The household's own days off, from HomeSM, as days of a holidays file\n# (docs/contracts/holidays.md). Give each a source before you share it.\n",
    );
    for (date, name) in days {
        let (y, md) = date.split_at(4.min(date.len()));
        out.push_str(&format!(
            "\n[[day]]\nid = \"own_{}\"\nrule = \"table\"\ndates = {{ {y} = {} }}\nkind = \"local\"\nareas = [{}]\nname = {{ en = {} }}\n",
            date.replace('-', "_"),
            q(md.trim_start_matches('-')),
            q(area),
            q(if name.is_empty() { "Day off" } else { name }),
        ));
    }
    out
}

/// The holiday layer of a home for the calendar: every day of the home's
/// areas (and the person's own) from one day to another, both counted, with
/// the area each holds in.
pub fn layer(core: &Core, home: &str, person: Option<&str>, from: i64, to: i64) -> Vec<(String, Day)> {
    let zone = core.home_time_zone(home).name.clone();
    let mut areas = core.holidays.home_areas(home, &zone);
    if let Some(own) = person.and_then(|p| core.holidays.area_of(home, Some(p), &zone))
        && !areas.iter().any(|a| a.id == own.id)
    {
        areas.push(own);
    }
    let mut out = Vec::new();
    for a in areas {
        if let Some(doc) = core.holidays.store.country(a.country()) {
            out.extend(
                homesm_holidays::days_between(&doc, &a, from, to)
                    .into_iter()
                    .map(|d| (a.id.clone(), d)),
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zones_give_countries() {
        assert_eq!(country_of_zone("Europe/London"), Some("GB"));
        assert_eq!(country_of_zone("America/Indiana/Indianapolis"), Some("US"));
        assert_eq!(country_of_zone("Europe/Warsaw"), Some("PL"));
        assert_eq!(country_of_zone("Asia/Tokyo"), Some("JP"));
        // An older name of a zone, and a zone of no country.
        assert_eq!(country_of_zone("Asia/Calcutta"), Some("IN"));
        // Older names the database links to a zone in another country.
        for (old, today, country) in [
            ("Africa/Asmera", "Africa/Asmara", "ER"),
            ("America/Coral_Harbour", "America/Atikokan", "CA"),
            ("Iceland", "Atlantic/Reykjavik", "IS"),
            ("Pacific/Ponape", "Pacific/Pohnpei", "FM"),
            ("Pacific/Truk", "Pacific/Chuuk", "FM"),
        ] {
            assert_eq!(country_of_zone(old), Some(country), "{old}");
            assert_eq!(country_of_zone(today), Some(country), "{today}");
        }
        assert_eq!(country_of_zone("Etc/UTC"), None);
        assert!(zones::ZONES.is_sorted_by(|a, b| a.0 < b.0));
    }

    #[tokio::test]
    async fn the_countries_with_their_areas_and_weekends() {
        use crate::api::tests::{As, call, home, person, session};
        let h = home().await;
        let amy = person(&h.core, "amy", crate::model::Rights::administrator()).await;
        let s = session(&h.core, &amy);
        let r = call(
            &h.core,
            As::Cookie(&s),
            None,
            "GET",
            "/holidays?lang=de",
            None,
            &[],
        )
        .await;
        let list = r.json["countries"].as_array().unwrap();
        assert!(list.len() >= 240, "{}", list.len());
        let of = |id: &str| list.iter().find(|c| c["id"] == id).unwrap();
        assert_eq!(of("DE")["name"], "Deutschland");
        assert_eq!(of("DE")["weekend"], json!(["sun", "sat"]));
        assert!(of("DE")["school"]["regions"].as_array().unwrap().len() > 16);
        assert!(of("GB").get("school").is_none());
        assert_eq!(of("SA")["weekend"], json!(["fri", "sat"]));
        let regions = of("MY")["regions"].as_array().unwrap();
        let kelantan = regions.iter().find(|a| a["id"] == "MY-03").unwrap();
        assert_eq!(kelantan["weekend"], json!(["fri", "sat"]));
        assert!(regions.iter().any(|a| a.get("weekend").is_none()));
    }

    #[test]
    fn a_place_suggests_the_deepest_area_its_names_match() {
        let de = Document::parse(&homesm_holidays::built_in_json("DE").unwrap()).unwrap();
        assert_eq!(
            suggest(&de, Some("Bayern"), Some("Augsburg"), Some("Augsburg")),
            "DE-BY:09761"
        );
        assert_eq!(
            suggest(
                &de,
                Some("Bayern"),
                Some("Landkreis Rosenheim"),
                Some("Rosenheim")
            ),
            "DE-BY"
        );
        assert_eq!(suggest(&de, None, None, Some("Augsburg")), "DE");
        let us = Document::parse(&homesm_holidays::built_in_json("US").unwrap()).unwrap();
        assert_eq!(
            suggest(&us, Some("Florida"), Some("Escambia County"), Some("Pensacola")),
            "US-FL:12033"
        );
        assert_eq!(
            suggest(&us, Some("Florida"), Some("Leon County"), Some("Tallahassee")),
            "US-FL"
        );
        let gb = Document::parse(&homesm_holidays::built_in_json("GB").unwrap()).unwrap();
        assert_eq!(
            suggest(
                &gb,
                Some("Scotland"),
                Some("City of Edinburgh"),
                Some("Edinburgh")
            ),
            "GB-SCT"
        );
        // A region named with its kind, and a town of its region's name.
        let at = Document::parse(&homesm_holidays::built_in_json("AT").unwrap()).unwrap();
        assert_eq!(
            suggest(&at, Some("Land Salzburg"), None, Some("Salzburg")),
            "AT-5"
        );
        // An area whose name ends in the place's.
        assert!(matches(
            us.areas
                .iter()
                .find(|a| &*a.id == "US-FL:12033")
                .and_then(|a| a.name.as_deref()),
            &["county".into()]
        ));
        // A group is never a place.
        assert_ne!(
            suggest(&us, Some("Florida"), Some("Florida state offices"), None),
            "US-FL:state-offices"
        );
    }

    #[test]
    fn own_days_as_a_holidays_file() {
        let toml = own_days_toml("GB-SCT", &[("2026-12-24".into(), "Workday \"home\"".into())]);
        assert!(toml.contains("id = \"own_2026_12_24\""));
        assert!(toml.contains("dates = { 2026 = \"12-24\" }"));
        assert!(toml.contains("areas = [\"GB-SCT\"]"));
        assert!(toml.contains("name = { en = \"Workday \\\"home\\\"\" }"));
    }
}
