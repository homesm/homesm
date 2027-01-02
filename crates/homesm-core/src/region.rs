//! How HomeSM shows things to each person (docs/contracts/api.md, "Language
//! and region"): the language, the unit of temperatures, the country whose
//! way of writing numbers and dates they read, the clock and the first day
//! of the week they chose, theirs in every home and on every device
//! (`person.region`). What they did not choose is left to what is around
//! them: the browser, the home. The values themselves stay in the
//! catalogue's units; the web UI writes them, and what the core writes for a
//! person takes their tag ([`Model::locale_of`]).

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::routing::get;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, R, St, ok};
use crate::changes::FORMAT;
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::groups::some_or_null;
use crate::model::Model;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Temperature {
    Celsius,
    Fahrenheit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Clock {
    H24,
    H12,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FirstDay {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

/// What a person chose; none for what they did not.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Region {
    /// One of the languages HomeSM is shown in, as it names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<Temperature>,
    /// ISO 3166-1, in capitals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock: Option<Clock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_day: Option<FirstDay>,
}

impl Region {
    /// As home.db keeps it (`person.region`, format 1); none for a person
    /// who chose nothing.
    pub fn doc(&self) -> Option<String> {
        if *self == Region::default() {
            return None;
        }
        let mut v = json!(self);
        v["format"] = json!(FORMAT);
        Some(v.to_string())
    }

    /// Read back from home.db or a home's package; what this program does
    /// not know is as if it had not been chosen.
    pub fn from_doc(doc: &str) -> Region {
        serde_json::from_str::<Json>(doc)
            .map(|v| Region::from_json(&v))
            .unwrap_or_default()
    }

    pub fn from_json(v: &Json) -> Region {
        fn one<T: serde::de::DeserializeOwned>(v: &Json, key: &str) -> Option<T> {
            serde_json::from_value(v.get(key)?.clone()).ok()
        }
        Region {
            language: one::<String>(v, "language").and_then(|l| homesm_words::known(&l).map(str::to_owned)),
            temperature: one(v, "temperature"),
            country: one::<String>(v, "country").filter(|c| homesm_words::is_country(c)),
            clock: one(v, "clock"),
            first_day: one(v, "first_day"),
        }
    }
}

impl Model {
    /// The language the home is said things in: the first run's, else English.
    pub fn home_language(&self) -> String {
        self.meta.language.clone().unwrap_or_else(|| "en".into())
    }

    /// The language a person reads: their own, else the home's.
    pub fn language_of(&self, person: &str) -> String {
        self.people
            .get(person)
            .and_then(|p| p.region.language.clone())
            .unwrap_or_else(|| self.home_language())
    }

    /// What a person chose; nothing for no one of the installation.
    pub fn region_of(&self, person: &str) -> Region {
        self.people
            .get(person)
            .map(|p| p.region.clone())
            .unwrap_or_default()
    }

    /// Whether temperatures are given to a person in °F: their own choice,
    /// else the home's.
    pub fn fahrenheit(&self, person: &str) -> bool {
        match self.people.get(person).and_then(|p| p.region.temperature) {
            Some(t) => t == Temperature::Fahrenheit,
            None => self.meta.temperature_unit.as_deref() == Some("fahrenheit"),
        }
    }

    /// How the core writes for a person: their language with their country,
    /// clock and unit of temperatures, as a tag `homesm_words` writes by; for
    /// no one of the installation, the home's.
    pub fn locale_of(&self, person: &str) -> String {
        let own = self.people.get(person).map(|p| &p.region);
        homesm_words::locale(
            &self.language_of(person),
            own.and_then(|r| r.country.as_deref()),
            own.and_then(|r| r.clock).map(|c| c == Clock::H12),
            self.fahrenheit(person),
        )
    }
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new().route("/region", get(mine).put(set_mine))
}

/// What a person chose, as the API's `Region`.
pub fn region_json(m: &Model, person: &str) -> Json {
    m.people
        .get(person)
        .map_or_else(|| json!({}), |p| json!(p.region))
}

async fn mine(State(core): St, Auth(p): Auth) -> R {
    ok(region_json(&lock(&core.model), &p.person))
}

/// `RegionChoice`: a field left out stays as it is, `null` takes the choice
/// back.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Choice {
    #[serde(default, deserialize_with = "some_or_null")]
    language: Option<Option<String>>,
    #[serde(default, deserialize_with = "some_or_null")]
    temperature: Option<Option<Temperature>>,
    #[serde(default, deserialize_with = "some_or_null")]
    country: Option<Option<String>>,
    #[serde(default, deserialize_with = "some_or_null")]
    clock: Option<Option<Clock>>,
    #[serde(default, deserialize_with = "some_or_null")]
    first_day: Option<Option<FirstDay>>,
}

fn chosen(was: &Region, b: Choice) -> Result<Region, ApiError> {
    let language = match b.language {
        None => was.language.clone(),
        Some(None) => None,
        Some(Some(l)) => Some(
            homesm_words::known(&l)
                .ok_or_else(|| ApiError::invalid("/language", "a language HomeSM is shown in"))?
                .to_owned(),
        ),
    };
    let country = b.country.unwrap_or_else(|| was.country.clone());
    if country.as_deref().is_some_and(|c| !homesm_words::is_country(c)) {
        return Err(ApiError::invalid("/country", "a country's ISO 3166-1 code: GB"));
    }
    Ok(Region {
        language,
        temperature: b.temperature.unwrap_or(was.temperature),
        country,
        clock: b.clock.unwrap_or(was.clock),
        first_day: b.first_day.unwrap_or(was.first_day),
    })
}

async fn set_mine(State(core): St, Auth(p): Auth, Body(b): Body<Choice>) -> R {
    // One change at a time: a choice is merged onto what the one before it
    // left, in home.db and in memory alike.
    let _one = core.region_writes.lock().await;
    let region = {
        let m = lock(&core.model);
        let was = m
            .people
            .get(&p.person)
            .ok_or_else(|| ApiError::not_found("person"))?;
        chosen(&was.region, b)?
    };
    let (person, doc) = (p.person.clone(), region.doc());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "UPDATE person SET region = ?2 WHERE id = ?1",
                    params![person, doc],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    let answer = {
        let mut m = lock(&core.model);
        let person = m
            .people
            .get_mut(&p.person)
            .ok_or_else(|| ApiError::not_found("person"))?;
        person.region = region;
        region_json(&m, &p.person)
    };
    core.bus.send(Topic::Region { person: p.person }, Json::Null);
    ok(answer)
}

#[cfg(test)]
mod tests;
