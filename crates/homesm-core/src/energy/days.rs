//! The day rollup: what a home used and paid on each closed local day,
//! kept once the day is closed (docs/architecture.md, "Energy", and A43).
//!
//! A local day is closed once every hour of it is written: none of its
//! hours waits in the history (an hour that ended and its batch, an hour
//! of time on, a meter's running hour begun less than two hours ago). The
//! core then stores, for each home and closed day, in `stats.db`, beside
//! the hourly rows they are made from:
//!
//! - its [`DayDoc`] in `energy_day (day, home, doc)`, keyed day first;
//! - its summary in `energy_sum`, keyed alike ([`summary`]): exactly what
//!   a period reads of the day, made from the document as it reads back,
//!   with the capacity fee's figures of the day in columns of their own;
//! - the home's 5-minute profile, a [`ProfileDay`], in
//!   `energy_profile (day, home, doc)`, a table of its own, so that a year's
//!   `GET /energy` never reads a profile; kept for ever, while 5-minute rows
//!   go after 10 days;
//! - for each closed local month, its summary in `energy_month`, keyed by
//!   the month ([`month_no`]) first ([`summary::write_month`]): what a
//!   period sums of its days, summed day by day, with each day's masks and
//!   flags, and the capacity fee's figures of the month in columns. Written
//!   by the rollup when the month's last day is made; any day of it made,
//!   marked to be made again or dropped takes it away in the same call.
//!   A period asked by month reads its whole closed months from these, its
//!   other days from their summaries; every sum adds a month's days first,
//!   then the months ([`ByMonth`]), so either way to the last bit.
//!
//! `doc` is the value's serde JSON with its format ([`DAY_FORMAT`]); a
//! figure that is 0 or none is left out of it, energy kept to 0.0001 Wh and
//! money to 0.0000001. A document keeps each part's figures, the grid parts'
//! own among them, never one person's view: an answer adds only the parts
//! the person may see (`Sum`), and the home's figures hour by hour are by
//! its roles, for someone who may see a grid part. Per-part hourly figures
//! are not stored: hourly rows are kept for ever, and a day cut at a moment
//! (a comparison's `cut`) reads them.
//!
//! A day is counted one way (`count_day`): `GET /energy` sums the days of
//! a period alike whether a day comes from its summary or from the hourly
//! rows. A period of more than 48 hours reads its closed days' summaries
//! through a read-only connection off the database thread
//! ([`each_summary`], [`crate::db::open_read`]), one at a time, and keeps
//! each day by the places of its parts, no name ([`Sum`]); the capacity fee
//! takes the days that walk read, and reads the summaries' columns of the
//! others ([`each_peaks`]); the running day, a day not closed yet, a day
//! being made again and a period's part day are worked out from the hourly
//! rows on the database thread, with what waits in the history; a whole
//! document is read where a day's hours are (the capacity fee's day cut at
//! a moment, a day made again). `GET /energy/export` reads the hourly rows a month at a time
//! through the same connection, and `GET /energy/profile` a closed day's
//! profile ([`profile_of`]) once its 5-minute rows are gone.
//!
//! The rollup (`roll_at`) runs after each batch of history the periodic
//! writes make: first the days rows were written late into (a gap's share
//! spread back, the rest of an hour the core stopped in) are marked to be
//! made again; then each home's days are made, a calendar month per
//! database call (`step`), oldest first, from the home's mark, else the
//! day after its newest document, else its first statistics, up to its
//! last local day that ended. A day before the home's first statistics
//! gets none.
//!
//! When what a day rests on changes, [`redo_from`] marks the home's days
//! from a day on, on the database thread inside the caller's call: the
//! earliest day asked is kept in `energy_redo (home, from_day)`, one row
//! per home. Called after the model holds the change, so that a document
//! the rollup made from the model before it is made again: tariffs (from
//! the first day they price otherwise, every day for another currency,
//! `tariffs_changed`), `PATCH /system`'s energy, an estimate set, changed
//! or taken away, the whole-home meter or a device's kind (every day), a
//! device that counts energy removed or moved to another home (from its
//! first hourly row), a constant estimate set, changed or taken away and a
//! load helper added, given other watts or removed (from the day its
//! device was added, energy/constant.rs), a package brought in (every
//! day); the home's time
//! zone drops its documents and makes every day again
//! (`time_zone_changed`). From then on [`walk`] passes the marked
//! days over until the rollup has made them again, every day after the
//! mark up to the last closed one (the battery's contents carry from day to
//! day), moving the mark on after each month, so a restart goes on where
//! it stopped. What came from 5-minute rows (`drawn_quarters`,
//! `peak_quarter`, `lowest_5min_w`, the profile) is kept from the stored
//! day once those rows are gone. A home whose newest day has no summary of
//! this format ([`DAY_FORMAT`]) has every day made again, so a raised
//! format, or documents an older program kept without a summary, are made
//! again by the rollup itself.
//!
//! Documents, summaries, profiles and the mark go with a flat's move-out as its
//! statistics do (`delete_home`), and are made again from the hourly rows
//! after a home is brought in: a home's package carries the rows, not the
//! documents.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::sync::Arc;

use homesm_base::time::{HOUR, MINUTE, civil_from_days, days_from_civil, now_ms};
use homesm_base::tz::TimeZone;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use super::quarters::QUARTER;
use super::tariffs::Tariffs;
use super::{Counted, How, Setup, Work, periods, roles};
use crate::api::ApiError;
use crate::core::{Core, lock};
use crate::history::{self, History, StatRow};
use crate::model::{DeviceRec, Model};

/// A 5-minute slot.
const FIVE: i64 = 5 * MINUTE;

/// The format of a stored [`DayDoc`] and [`ProfileDay`]: a document of
/// another format is not read (its day is worked out from the hourly rows,
/// and made again). 2: counted by roles, every part with its
/// energy each way, the home's figures by the balance. 4: the day's balance
/// (`balance`), each consumer and charger part's energy at what the home
/// paid in it. 5: in a building, the day's shared solar (`shared`), and the
/// flat's balance with the building's sun in it. 6: each day's summary
/// beside its document (`energy_sum`, [`summary`]), and `drawn_quarters`
/// empty on a day without 5-minute rows. A day whose summary is of another
/// format, or missing, is made again with every day of its home.
pub const DAY_FORMAT: u32 = 6;

/// The format of a stored [`ProfileDay`], its own apart from the day
/// documents' (review nit 1): a profile of another is not read.
pub const PROFILE_FORMAT: u32 = 4;

fn is_zero(x: &f64) -> bool {
    *x == 0.0
}

fn no_bits(x: &u32) -> bool {
    *x == 0
}

/// One home's closed local day, as `energy_day` keeps it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DayDoc {
    /// [`DAY_FORMAT`].
    pub format: u32,
    /// The local day, as days since 1970-01-01 in the home's time zone
    /// (`TimeZone::local_day` of its midnight).
    pub day: i64,
    /// Its midnight, UTC ms.
    pub start: i64,
    /// The next day's midnight, UTC ms.
    pub end: i64,
    /// Its hours: the whole hours of UTC that count in it, as `GET /energy`
    /// counts an hour in the day it starts in, from the whole hour its
    /// midnight is in; 23, 24 or 25, one more where the offset is not whole
    /// hours. Hour `k` of the day, bit `k` of every mask, starts `k` hours
    /// after that whole hour.
    pub hours: u8,
    /// Every part counted that day, as `GET /energy` counts parts (an energy
    /// meter, a charger, an energy-from-power helper, an estimate), that
    /// counted energy or holds a flag that day; the grid parts among them
    /// (`role`), each with its own count before netting.
    pub parts: Vec<PartDay>,
    /// The home's figures hour by hour, [`DayDoc::hours`] entries, oldest
    /// first, by its roles.
    pub home_hours: Vec<HourDay>,
    /// The standing charges' share of this day, of the electricity tariffs
    /// in force that day (import and export); none when they
    /// have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_cost: Option<f64>,
    /// The currency of every cost of the day (the home's, ISO 4217); none
    /// without an electricity tariff in force that day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// The kind of the electricity tariff in force that day, in
    /// `EnergyUse.price`'s words: `fixed`, `time_of_use` or `hourly` (a
    /// `device` tariff); none without one, a day before the first tariff's
    /// `valid_from`, whose hours cost nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_kind: Option<String>,
    /// The hours a device tariff priced at its `fallback`, for want of a
    /// price from its device (a mask): with the parts' [`PartDay::hours`],
    /// `GET /energy`'s `fixed_price_hours` of the parts a person sees.
    #[serde(default, skip_serializing_if = "no_bits")]
    pub fallback_hours: u32,
    /// The hours before the first tariff's `valid_from`, with no price (a
    /// mask): `unpriced_hours` likewise.
    #[serde(default, skip_serializing_if = "no_bits")]
    pub unpriced_hours: u32,
    /// The day's hour with the most energy drawn from the grid, netted as
    /// `grid.drawn_wh` counts it: its start (UTC ms) and its Wh; of the
    /// measured parts together in a home with no grid part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_hour: Option<(i64, f64)>,
    /// The day's quarter hour with the most energy drawn, of
    /// [`DayDoc::drawn_quarters`]: its start (UTC ms) and its Wh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_quarter: Option<(i64, f64)>,
    /// The energy drawn from the grid in each quarter hour of the day, in
    /// Wh, netted by 5-minute step as `grid.drawn_wh` counts it, from the
    /// quarter hour its midnight is in: made from the 5-minute rows while
    /// they are kept, carried over once they are gone, so that a month's
    /// peaks and its capacity fee never move. None for a quarter hour with
    /// no figure; empty with no grid part or no 5-minute rows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drawn_quarters: Vec<Option<f64>>,
    /// The lowest mean power of a 5-minute slot of the day, in W: of the
    /// grid part, else of the measured parts together (the profile's
    /// `home`, in the slots where every part it adds has a figure).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lowest_5min_w: Option<f64>,
    /// The grid's low-carbon share over the day, for each kind of share a
    /// device gives (`grid.low_carbon`); empty without a grid part or a
    /// share.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub low_carbon: Vec<LowDay>,
    /// The day's balance (energy/balance.rs): its streams and flows, the
    /// sun's and the batteries' figures, CO₂ and the money the sun saved, the
    /// batteries' losses and the mix they held at the day's end, which the
    /// next day starts from; none without a grid part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance: Option<super::balance::DayBalance>,
    /// In a building, the day's shared solar and common use
    /// (energy/sharing.rs): a flat's own shares, the common areas' every
    /// flat's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<super::sharing::Sums>,
    /// Gas, water and heat: each medium's figures of the day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<Json>,
    /// The morning's solar forecast for the day, kept against what the sun
    /// gave.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forecast: Option<Json>,
    /// The day's quarter-hour energies and their costs, so that a tariff
    /// change reprices them once their 5-minute rows are gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quarters: Option<Json>,
    /// Its grid parts as it was counted (each part with the values it is
    /// read from, which its `invert` sets): a day made again once its
    /// 5-minute rows are gone keeps what was netted by step only while they
    /// are the same (review A.2).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grid_parts: Vec<GridSig>,
}

/// A grid part as a day counted it: its device, part, and the values into
/// it and out of it.
pub type GridSig = (String, String, Option<i64>, Option<i64>);

/// The grid parts of `w`, in order.
fn grid_sig(w: &Work) -> Vec<GridSig> {
    let mut out: Vec<GridSig> = w
        .parts
        .iter()
        .filter(|(c, _)| c.role == roles::Role::Grid)
        .map(|(c, _)| (c.device.clone(), c.part.clone(), c.value, c.out))
        .collect();
    out.sort();
    out
}

/// A day made again once its 5-minute rows are gone (`doc`, from the hourly
/// rows) with what its stored day `old` netted by step: while its grid
/// parts are what they were, each hour keeps its stored drawn, returned and
/// netting (the home's use moved by the difference), and the day its
/// quarter hours and peaks; when they changed, the day is by the hour: its
/// quarter-hour peaks dropped and no hour netted (review A.2, A.8).
fn carried(doc: &mut DayDoc, old: &DayDoc) {
    doc.lowest_5min_w = old.lowest_5min_w;
    let same = old.grid_parts.is_empty() || old.grid_parts == doc.grid_parts;
    if !same {
        doc.drawn_quarters = Vec::new();
        doc.peak_quarter = None;
        for h in &mut doc.home_hours {
            h.netted = false;
        }
        return;
    }
    // An older day's quarter hours with no figure are none (empty).
    if old.drawn_quarters.iter().any(Option::is_some) {
        doc.drawn_quarters = old.drawn_quarters.clone();
    }
    doc.peak_quarter = old.peak_quarter;
    for h in &mut doc.home_hours {
        let Some(o) = old.home_hours.iter().find(|o| o.start == h.start) else {
            continue;
        };
        let (Some(od), Some(nd)) = (o.drawn_wh, h.drawn_wh) else {
            continue;
        };
        let (or, nr) = (o.returned_wh.unwrap_or(0.0), h.returned_wh.unwrap_or(0.0));
        h.home_wh += (od - nd) - (or - nr);
        if let Some(p) = h.price {
            h.cost = Some(od / 1000.0 * p);
        }
        h.credit = match (h.credit, nr > 0.0) {
            (Some(c), true) => Some(c * or / nr),
            (Some(_), false) => o.credit,
            (None, _) => None,
        };
        h.drawn_wh = Some(od);
        h.returned_wh = o.returned_wh;
        h.netted = o.netted;
    }
    doc.peak_hour = doc
        .home_hours
        .iter()
        .filter_map(|x| x.drawn_wh.map(|d| (x.start, d)))
        .filter(|(_, d)| *d > 0.0)
        .fold(None, |best: Option<(i64, f64)>, x| match best {
            Some(b) if b.1 >= x.1 => Some(b),
            _ => Some(x),
        });
}

/// One part's figures of a day.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PartDay {
    pub device: String,
    pub part: String,
    /// The statistics value its hourly rows are kept under
    /// (`stat_hour.value_id`).
    pub value: i64,
    /// Its role as it counted that day, in `GET /energy`'s words
    /// (`EnergyRole`: `grid`, `solar`, `battery`, `charger`, `consumer`,
    /// `home`).
    pub role: String,
    /// What it measured that day, in Wh.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub measured_wh: f64,
    /// What it was estimated to use that day, in Wh.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub estimated_wh: f64,
    /// What came out of it that day (returned to the grid, produced,
    /// discharged, given back by a car), in Wh.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub exported_wh: f64,
    /// Its energy's cost that day, each hour at what the home paid; none
    /// without an electricity tariff in force that day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    /// The hours it counted energy in (a mask, bit `k` for hour `k`).
    #[serde(default, skip_serializing_if = "no_bits")]
    pub hours: u32,
    /// The hours whose cost was priced by their quarter hours (a mask).
    #[serde(default, skip_serializing_if = "no_bits")]
    pub quarter_hours: u32,
    /// Each statistics flag it holds that day (a `StatisticFlag` word) with
    /// a mask of the day's hours that hold it, so that an hour is counted
    /// once across parts by OR.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<(String, u32)>,
}

/// One hour of the home's figures of a day, by its roles. Energies are
/// amounts, never signed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HourDay {
    /// The hour's start, UTC ms.
    pub start: i64,
    /// The counted parts' measured energy together, the grid parts not
    /// among them.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub measured_wh: f64,
    /// The estimated parts' energy together.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub estimated_wh: f64,
    /// What the home's energy cost in the hour: the energy drawn's with a
    /// grid part, else the parts'; none without a price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    /// The hour's electricity import price per kWh in the day's currency,
    /// as the tariff in force priced the hour; none without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<f64>,
    /// Drawn from the grid, netted as `grid.drawn_wh` counts it; none with
    /// no grid part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drawn_wh: Option<f64>,
    /// Returned to the grid, netted as `grid.returned_wh` counts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub returned_wh: Option<f64>,
    /// What the sun gave; none with no solar part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub produced_wh: Option<f64>,
    /// Into the home batteries and out of them; none with no battery part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charged_wh: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discharged_wh: Option<f64>,
    /// The home's use, as `GET /energy`'s `home.wh` counts it: by the
    /// balance with a grid part (drawn + produced + discharged − returned −
    /// charged), else the parts' together.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub home_wh: f64,
    /// The energy returned's credit at the export tariff's price; none
    /// without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit: Option<f64>,
    /// What the home parts counted, at their top level; none with no home
    /// part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meter_wh: Option<f64>,
    /// Drawn and returned were netted across several grid parts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub netted: bool,
}

/// One kind of the grid's low-carbon share over a day
/// ([`DayDoc::low_carbon`]), summed over its hours as `grid.low_carbon`
/// weighs them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LowDay {
    /// `fossil_free` or `renewable`.
    pub kind: String,
    /// The device its share came from.
    pub source: String,
    /// The energy drawn in the hours with a share, in Wh.
    pub covered_wh: f64,
    /// Of it, what was low-carbon, in Wh.
    pub low_wh: f64,
    /// The hours with energy drawn and no share.
    #[serde(default)]
    pub missing: u32,
}

/// One home's power over a closed local day in 5-minute slots, as
/// `energy_profile` keeps it (`GET /energy/profile`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProfileDay {
    /// [`DAY_FORMAT`].
    pub format: u32,
    /// The local day, as days since 1970-01-01 in the home's time zone.
    pub day: i64,
    /// Its midnight, UTC ms: the first slot's start.
    pub start: i64,
    /// The slots' length in minutes: 5.
    pub slot_minutes: u8,
    /// Each stream the home has a part for, by its name in the API (`grid`,
    /// `solar`, `battery`, `home`, `estimated`): a mean power in W per slot,
    /// 276, 288 or 300 of them, none where it is not known. The whole home's
    /// streams; the answer leaves out those the person may not have.
    pub streams: BTreeMap<String, Vec<Option<f32>>>,
}

// ------------------------------------------------------------------ stored

/// The summaries of format `?4` of the home `?3` from the day `?1` to the
/// day `?2`, in the days `energy_sum` holds, oldest first, with the
/// capacity fee's figures: one seek per day (db/plans.rs).
pub(crate) fn sums_sql() -> String {
    format!(
        "SELECT day, top_hour, top_hour_wh, top_quarter, top_quarter_wh, peak_quarter, peak_quarter_wh, sum
         FROM energy_sum WHERE day IN {} AND home = ?3 AND format = ?4 ORDER BY day",
        crate::db::buckets_within("energy_sum", "day", "?1", "?2")
    )
}

/// [`sums_sql`]'s days with the capacity fee's figures alone, no blob read.
pub(crate) fn peaks_sql() -> String {
    format!(
        "SELECT day, top_hour, top_hour_wh, top_quarter, top_quarter_wh, peak_quarter, peak_quarter_wh
         FROM energy_sum WHERE day IN {} AND home = ?3 AND format = ?4 ORDER BY day",
        crate::db::buckets_within("energy_sum", "day", "?1", "?2")
    )
}

/// The month summaries of format `?4` of the home `?3` from the month `?1`
/// to the month `?2` ([`month_no`]), in the months `energy_month` holds,
/// oldest first, with the capacity fee's figures: one seek per month
/// (db/plans.rs).
pub(crate) fn months_sql() -> String {
    format!(
        "SELECT month, top1, top1_wh, top2, top2_wh, top3, top3_wh, top_quarter, top_quarter_wh,
                peak_quarter, peak_quarter_wh, sum
         FROM energy_month WHERE month IN {} AND home = ?3 AND format = ?4 ORDER BY month",
        crate::db::buckets_within("energy_month", "month", "?1", "?2")
    )
}

/// [`months_sql`]'s months with the capacity fee's figures alone, no blob
/// read.
pub(crate) fn month_peaks_sql() -> String {
    format!(
        "SELECT month, top1, top1_wh, top2, top2_wh, top3, top3_wh, top_quarter, top_quarter_wh,
                peak_quarter, peak_quarter_wh
         FROM energy_month WHERE month IN {} AND home = ?3 AND format = ?4 ORDER BY month",
        crate::db::buckets_within("energy_month", "month", "?1", "?2")
    )
}

/// The month summaries of the home `?3` from the month `?1` to the month
/// `?2`, one seek per month: a day of them made again or marked, a flat's
/// move-out, a time zone changed.
pub(crate) fn delete_months_sql() -> String {
    format!(
        "DELETE FROM energy_month WHERE month IN {} AND home = ?3",
        crate::db::buckets_within("energy_month", "month", "?1", "?2")
    )
}

/// A local day's calendar month, as months since the year 0's first
/// (`energy_month`'s key): dense, so its range seeks month by month.
pub(crate) fn month_no(day: i64) -> i64 {
    let (y, m, _) = civil_from_days(day);
    y * 12 + i64::from(m) - 1
}

/// The first local day of the month `no` ([`month_no`]).
pub(crate) fn month_first(no: i64) -> i64 {
    days_from_civil(
        no.div_euclid(12),
        u32::try_from(no.rem_euclid(12) + 1).unwrap_or(1),
        1,
    )
}

/// The home `?3`'s newest document from the day `?1` to the day `?2`: the
/// days walked down from `?2`, stopping at the first.
pub(crate) fn newest_sql() -> String {
    format!(
        "SELECT day FROM energy_day WHERE day IN {} AND home = ?3 ORDER BY day DESC LIMIT 1",
        crate::db::buckets_within("energy_day", "day", "?1", "?2")
    )
}

/// The documents and profiles of the home `?3` from the day `?1` to the
/// day `?2`, one seek per day: a flat's move-out, a time zone changed.
pub(crate) fn delete_sql(table: &str) -> String {
    format!(
        "DELETE FROM {table} WHERE day IN {} AND home = ?3",
        crate::db::buckets_within(table, "day", "?1", "?2")
    )
}

/// One day's document of a home.
pub(crate) const DOC_SQL: &str = "SELECT doc FROM energy_day WHERE day = ?1 AND home = ?2";
/// One day's summary of format `?3` of a home.
pub(crate) const SUM_SQL: &str = "SELECT sum FROM energy_sum WHERE day = ?1 AND home = ?2 AND format = ?3";
/// The format of one day's summary of a home.
pub(crate) const SUM_FORMAT_SQL: &str = "SELECT format FROM energy_sum WHERE day = ?1 AND home = ?2";
/// One day's profile of a home.
pub(crate) const PROFILE_SQL: &str = "SELECT doc FROM energy_profile WHERE day = ?1 AND home = ?2";
/// A home's mark: its days from it on wait to be made again.
pub(crate) const MARK_SQL: &str = "SELECT from_day FROM energy_redo WHERE home = ?1";
const WRITE_DOC_SQL: &str = "INSERT OR REPLACE INTO energy_day (day, home, doc) VALUES (?1, ?2, ?3)";
const WRITE_PROFILE_SQL: &str = "INSERT OR REPLACE INTO energy_profile (day, home, doc) VALUES (?1, ?2, ?3)";
const WRITE_SUM_SQL: &str = "INSERT OR REPLACE INTO energy_sum
     (day, home, format, top_hour, top_hour_wh, top_quarter, top_quarter_wh, peak_quarter, peak_quarter_wh, sum)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)";
const WRITE_MONTH_SQL: &str = "INSERT OR REPLACE INTO energy_month
     (month, home, format, top1, top1_wh, top2, top2_wh, top3, top3_wh, top_quarter, top_quarter_wh,
      peak_quarter, peak_quarter_wh, sum)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)";
const REDO_SQL: &str = "INSERT INTO energy_redo (home, from_day) VALUES (?1, ?2)
     ON CONFLICT (home) DO UPDATE SET from_day = min(from_day, excluded.from_day)";
const MOVE_MARK_SQL: &str = "UPDATE energy_redo SET from_day = ?2 WHERE home = ?1";
pub(crate) const UNMARK_SQL: &str = "DELETE FROM energy_redo WHERE home = ?1";

fn e(e: rusqlite::Error) -> String {
    e.to_string()
}

/// `f` in a savepoint of `stats`: what it writes is kept whole or not at
/// all, inside a caller's transaction or on its own.
fn whole<T>(stats: &Connection, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    stats.execute_batch("SAVEPOINT energy_days").map_err(e)?;
    match f() {
        Ok(x) => {
            stats.execute_batch("RELEASE energy_days").map_err(e)?;
            Ok(x)
        }
        Err(x) => {
            let _ = stats.execute_batch("ROLLBACK TO energy_days; RELEASE energy_days");
            Err(x)
        }
    }
}

/// The day from which a home's documents wait to be made again, if any.
pub(crate) fn mark_of(stats: &Connection, home: &str) -> Result<Option<i64>, String> {
    stats
        .prepare_cached(MARK_SQL)
        .and_then(|mut st| st.query_row([home], |r| r.get(0)).optional())
        .map_err(e)
}

/// A stored document read, none for one of another format or one that
/// cannot be read (its day is then worked out from the hourly rows).
fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8], format: impl Fn(&T) -> u32) -> Option<T> {
    serde_json::from_slice::<T>(bytes)
        .ok()
        .filter(|d| format(d) == DAY_FORMAT)
}

/// A day's capacity figures as `energy_sum` keeps them: its highest hour,
/// its highest quarter hour and its document's peak quarter hour, each its
/// start and Wh (capacity.rs, `DayPeaks`).
pub(crate) type Peaks = [Option<(i64, f64)>; 3];

/// The capacity figures of a summary's row, from its column `at` on.
fn peaks_of(r: &rusqlite::Row<'_>, at: usize) -> Peaks {
    let one = |i: usize| -> Option<(i64, f64)> {
        Some((
            r.get::<_, Option<i64>>(i).ok().flatten()?,
            r.get::<_, Option<f64>>(i + 1).ok().flatten()?,
        ))
    };
    [one(at), one(at + 2), one(at + 4)]
}

/// Walks a home's summaries (`sql`, [`sums_sql`] or [`peaks_sql`]) of the
/// local days `days`, oldest first: those at or after the home's mark to be
/// made again, and those of another format, are not handed over (the caller
/// works them out from the hourly rows). The mark and the rows are read in
/// one read transaction, so that a mark set meanwhile never lets an old
/// summary through. The first error, `f`'s or the file's, ends the walk.
fn walk(
    stats: &Connection,
    home: &str,
    days: Range<i64>,
    sql: &str,
    mut f: impl FnMut(&rusqlite::Row<'_>) -> Result<(), String>,
) -> Result<(), String> {
    let tx = stats.unchecked_transaction().map_err(e)?;
    let end = mark_of(&tx, home)?.map_or(days.end, |m| m.min(days.end));
    if days.start < end {
        let mut st = tx.prepare_cached(sql).map_err(e)?;
        let mut rows = st
            .query(params![days.start, end - 1, home, DAY_FORMAT])
            .map_err(e)?;
        while let Some(r) = rows.next().map_err(e)? {
            f(r)?;
        }
    }
    drop(tx);
    Ok(())
}

/// A home's summaries of the local days `days`, oldest first, each handed
/// to `f` with its day, its capacity figures and its blob as it is read,
/// one in memory at a time ([`walk`]). `stats` is `stats.db` opened with
/// [`crate::db::open_read`], off the database thread.
pub(super) fn each_summary(
    stats: &Connection,
    home: &str,
    days: Range<i64>,
    mut f: impl FnMut(i64, Peaks, &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    walk(stats, home, days, &sums_sql(), |r| {
        let day: i64 = r.get(0).map_err(e)?;
        match r.get_ref(7).ok().and_then(|v| v.as_blob().ok()) {
            Some(blob) => f(day, peaks_of(r, 1), blob),
            None => Ok(()),
        }
    })
}

/// The month summaries of a home's whole months within the local days
/// `days` (`sql`, [`months_sql`] or [`month_peaks_sql`]), oldest first,
/// those that end before its mark alone: a month with a day at or after the
/// mark is not handed over. The mark and the rows are read in one read
/// transaction, as [`walk`] reads them.
fn walk_months(
    stats: &Connection,
    home: &str,
    days: Range<i64>,
    sql: &str,
    mut f: impl FnMut(&rusqlite::Row<'_>) -> Result<(), String>,
) -> Result<(), String> {
    if days.start >= days.end {
        return Ok(());
    }
    let tx = stats.unchecked_transaction().map_err(e)?;
    let end = mark_of(&tx, home)?.map_or(days.end, |m| m.min(days.end));
    let first = month_no(days.start) + i64::from(month_first(month_no(days.start)) != days.start);
    let last = month_no(end) - 1;
    if first <= last && end > days.start {
        let mut st = tx.prepare_cached(sql).map_err(e)?;
        let mut rows = st.query(params![first, last, home, DAY_FORMAT]).map_err(e)?;
        while let Some(r) = rows.next().map_err(e)? {
            f(r)?;
        }
    }
    drop(tx);
    Ok(())
}

/// The capacity figures of a month summary's row ([`month_peaks_sql`]).
fn month_peaks_of(r: &rusqlite::Row<'_>) -> super::capacity::MonthPeaks {
    let one = |i: usize| -> Option<(i64, f64)> {
        Some((
            r.get::<_, Option<i64>>(i).ok().flatten()?,
            r.get::<_, Option<f64>>(i + 1).ok().flatten()?,
        ))
    };
    super::capacity::MonthPeaks {
        hours: [one(1), one(3), one(5)].into_iter().flatten().collect(),
        quarter: one(7),
        peak_quarter: one(9),
    }
}

/// A home's month summaries of its whole months within the local days
/// `days`, oldest first, each handed to `f` with its first day, its
/// capacity figures and its blob ([`walk_months`]).
pub(super) fn each_month(
    stats: &Connection,
    home: &str,
    days: Range<i64>,
    mut f: impl FnMut(i64, super::capacity::MonthPeaks, &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    walk_months(stats, home, days, &months_sql(), |r| {
        let no: i64 = r.get(0).map_err(e)?;
        match r.get_ref(11).ok().and_then(|v| v.as_blob().ok()) {
            Some(blob) => f(month_first(no), month_peaks_of(r), blob),
            None => Ok(()),
        }
    })
}

/// [`each_month`]'s months with their capacity figures alone.
pub(super) fn each_month_peaks(
    stats: &Connection,
    home: &str,
    days: Range<i64>,
    mut f: impl FnMut(i64, super::capacity::MonthPeaks) -> Result<(), String>,
) -> Result<(), String> {
    walk_months(stats, home, days, &month_peaks_sql(), |r| {
        let no: i64 = r.get(0).map_err(e)?;
        f(month_first(no), month_peaks_of(r))
    })
}

/// The capacity figures of a home's month that starts on the local day
/// `first`, if it has its summary.
pub(super) fn month_peaks(
    stats: &Connection,
    home: &str,
    first: i64,
) -> Result<Option<super::capacity::MonthPeaks>, String> {
    let mut out = None;
    let end = periods::month_end(first) + 1;
    each_month_peaks(stats, home, first..end, |_, m| {
        out = Some(m);
        Ok(())
    })?;
    Ok(out)
}

/// The month of `day` summed again from its days' summaries, within the
/// rollup's call that made `day`'s days up to `to`: its summary goes, and
/// is written again once its last day is made and every day of it has its
/// summary of this format ([`summary::write_month`]).
fn month_again(stats: &Connection, home: &str, day: i64, to: i64) -> Result<(), String> {
    let (first, last) = super::capacity::month_of(day);
    let no = month_no(first);
    stats
        .prepare_cached(&delete_months_sql())
        .and_then(|mut st| st.execute(params![no, no, home]))
        .map_err(e)?;
    if to < last {
        return Ok(());
    }
    let mut blobs: Vec<Vec<u8>> = Vec::new();
    let mut peaks: Vec<super::capacity::DayPeaks> = Vec::new();
    {
        let mut st = stats.prepare_cached(&sums_sql()).map_err(e)?;
        let mut rows = st.query(params![first, last, home, DAY_FORMAT]).map_err(e)?;
        while let Some(r) = rows.next().map_err(e)? {
            let day: i64 = r.get(0).map_err(e)?;
            if day != first + blobs.len() as i64 {
                return Ok(());
            }
            peaks.push(super::capacity::DayPeaks::from_columns(peaks_of(r, 1)));
            blobs.push(r.get(7).map_err(e)?);
        }
    }
    if blobs.len() as i64 != last - first + 1 {
        return Ok(());
    }
    let list: Vec<&[u8]> = blobs.iter().map(Vec::as_slice).collect();
    let Some(blob) = summary::write_month(&list) else {
        return Ok(());
    };
    let m = super::capacity::MonthPeaks::of(&peaks);
    let top = |k: usize| m.hours.get(k).copied();
    let (t1, t2, t3) = (top(0), top(1), top(2));
    stats
        .prepare_cached(WRITE_MONTH_SQL)
        .and_then(|mut st| {
            st.execute(params![
                no,
                home,
                DAY_FORMAT,
                t1.map(|x| x.0),
                t1.map(|x| x.1),
                t2.map(|x| x.0),
                t2.map(|x| x.1),
                t3.map(|x| x.0),
                t3.map(|x| x.1),
                m.quarter.map(|x| x.0),
                m.quarter.map(|x| x.1),
                m.peak_quarter.map(|x| x.0),
                m.peak_quarter.map(|x| x.1),
                blob,
            ])
        })
        .map_err(e)?;
    Ok(())
}

/// A home's days of `days` with a summary, oldest first, each handed to
/// `f` with its capacity figures alone, no blob read ([`walk`]).
pub(super) fn each_peaks(
    stats: &Connection,
    home: &str,
    days: Range<i64>,
    mut f: impl FnMut(i64, Peaks) -> Result<(), String>,
) -> Result<(), String> {
    walk(stats, home, days, &peaks_sql(), |r| {
        let day: i64 = r.get(0).map_err(e)?;
        f(day, peaks_of(r, 1))
    })
}

/// The mix the balance of a home's day ended with, from its summary: what
/// the next day's starts from (energy/balance.rs).
pub(super) fn mix_end_of(
    stats: &Connection,
    home: &str,
    day: i64,
) -> Result<Option<super::balance::Mix>, String> {
    let bytes: Option<Vec<u8>> = stats
        .prepare_cached(SUM_SQL)
        .and_then(|mut st| {
            st.query_row(params![day, home, DAY_FORMAT], |r| r.get(0))
                .optional()
        })
        .map_err(e)?;
    Ok(bytes.and_then(|b| summary::mix_end(&b)))
}

/// Whether a home's day has its summary of this format.
fn summary_current(stats: &Connection, home: &str, day: i64) -> Result<bool, String> {
    let format: Option<i64> = stats
        .prepare_cached(SUM_FORMAT_SQL)
        .and_then(|mut st| st.query_row(params![day, home], |r| r.get(0)).optional())
        .map_err(e)?;
    Ok(format == Some(i64::from(DAY_FORMAT)))
}

/// A home's stored profile of a local day, if it has one of this format.
pub fn profile_of(stats: &Connection, home: &str, day: i64) -> Result<Option<ProfileDay>, String> {
    let bytes: Option<Vec<u8>> = stats
        .prepare_cached(PROFILE_SQL)
        .and_then(|mut st| st.query_row(params![day, home], |r| r.get(0)).optional())
        .map_err(e)?;
    Ok(bytes
        .and_then(|b| serde_json::from_slice::<ProfileDay>(&b).ok())
        .filter(|d| d.format == PROFILE_FORMAT))
}

/// A home's stored document of a local day, of any format it can read: a
/// raised format keeps the figures its days carry (drawn quarters, peaks)
/// from the old document's fields it still knows (review nit 1).
fn carried_of(stats: &Connection, home: &str, day: i64) -> Result<Option<DayDoc>, String> {
    let bytes: Option<Vec<u8>> = stats
        .prepare_cached(DOC_SQL)
        .and_then(|mut st| st.query_row(params![day, home], |r| r.get(0)).optional())
        .map_err(e)?;
    Ok(bytes.and_then(|b| serde_json::from_slice::<DayDoc>(&b).ok()))
}

/// A home's stored document of a local day, if it has one of this format.
pub(super) fn doc_of(stats: &Connection, home: &str, day: i64) -> Result<Option<DayDoc>, String> {
    let bytes: Option<Vec<u8>> = stats
        .prepare_cached(DOC_SQL)
        .and_then(|mut st| st.query_row(params![day, home], |r| r.get(0)).optional())
        .map_err(e)?;
    Ok(bytes.and_then(|b| parse::<DayDoc>(&b, |d| d.format)))
}

/// Asks for a home's days from `day` on to be made again, on the database
/// thread inside the caller's call: the earliest day asked is kept in
/// `energy_redo`, on the disk with the change. `day` may be before the
/// home's first document (`i64::MIN`: every day).
pub fn redo_from(dbs: &crate::db::Dbs, home: &str, day: i64) -> Result<(), String> {
    whole(&dbs.stats, || {
        crate::db::exec_cached(&dbs.stats, REDO_SQL, params![home, day]).map_err(e)?;
        // The months that hold a day from `day` on, summed again once their
        // days are made again.
        let from = match day {
            i64::MIN => i64::MIN,
            d => month_no(d),
        };
        dbs.stats
            .prepare_cached(&delete_months_sql())
            .and_then(|mut st| st.execute(params![from, i64::MAX, home]))
            .map_err(e)?;
        Ok(())
    })
}

/// [`redo_from`] in a database call of its own, after the model holds the
/// change, so that a document the rollup made from the model before it is
/// made again; said in the log when it fails.
pub(crate) async fn redo(core: &Core, home: &str, day: i64) {
    // What the days rest on changed: the Energy device's figures too.
    super::device::touch_home(core, home);
    let h = home.to_owned();
    if let Err(x) = core.db.call(move |dbs| redo_from(dbs, &h, day)).await {
        tracing::warn!("energy: the days of {home} from {day} on were not marked to be made again: {x}");
    }
}

/// The local day of a device's first hourly row of the values `values`
/// (its parts that count energy), in `tz`: where a device added with
/// history, removed or moved changes a home's days from.
pub(crate) fn first_day(stats: &Connection, tz: &TimeZone, values: &[i64]) -> Result<Option<i64>, String> {
    let mut first: Option<i64> = None;
    for v in values {
        if let Some(h) = super::first_stored_hour(stats, *v)? {
            first = Some(first.map_or(h, |f| f.min(h)));
        }
    }
    Ok(first.map(|h| tz.local_day(h)))
}

/// Deletes every home's documents and profiles of the days that have not
/// ended at `now`, which a clock that ran ahead came past: each is made when
/// its day ends. With the day before, as a home's day may end a day sooner.
pub(crate) fn delete_after(stats: &Connection, now: i64) -> rusqlite::Result<()> {
    let day = now.div_euclid(homesm_base::time::DAY) - 1;
    for table in ["energy_day", "energy_sum", "energy_profile"] {
        stats.execute(&format!("DELETE FROM {table} WHERE day >= ?1"), [day])?;
    }
    stats.execute("DELETE FROM energy_month WHERE month >= ?1", [month_no(day)])?;
    Ok(())
}

/// Deletes a home's documents, profiles and mark: a flat's move-out.
pub(crate) fn delete_home(stats: &Connection, home: &str) -> Result<usize, String> {
    let mut n = 0;
    for table in ["energy_day", "energy_sum", "energy_profile"] {
        n += stats
            .prepare_cached(&delete_sql(table))
            .and_then(|mut st| st.execute(params![i64::MIN, i64::MAX, home]))
            .map_err(e)?;
    }
    n += stats
        .prepare_cached(&delete_months_sql())
        .and_then(|mut st| st.execute(params![i64::MIN, i64::MAX, home]))
        .map_err(e)?;
    n += crate::db::exec_cached(stats, UNMARK_SQL, [home]).map_err(e)?;
    // Its charging sessions (energy/sessions.rs).
    n += super::sessions::delete_home(stats, home)?;
    Ok(n)
}

/// A home's time zone changed: its documents are of local days that are
/// no longer its, so they go, and every day is made again. Its profiles
/// stay: one is read only for a day whose midnight it starts at.
pub(crate) fn time_zone_changed(dbs: &crate::db::Dbs, home: &str) -> Result<(), String> {
    whole(&dbs.stats, || {
        for table in ["energy_day", "energy_sum"] {
            dbs.stats
                .prepare_cached(&delete_sql(table))
                .and_then(|mut st| st.execute(params![i64::MIN, i64::MAX, home]))
                .map_err(e)?;
        }
        // Its month summaries with them (redo_from).
        redo_from(dbs, home, i64::MIN)
    })
}

// ------------------------------------------------------------------ a day counted

/// The mask bit of the hour that starts at `hour` in a day whose first
/// whole hour is `base`; none outside the day's 32 first hours.
fn bit(base: i64, hour: i64) -> u32 {
    u32::try_from((hour - base).div_euclid(HOUR))
        .ok()
        .filter(|k| *k < 32)
        .map_or(0, |k| 1 << k)
}

/// The figures of day `i` of `w` (its midnight `w.days[i]`, within the
/// period), counted as `GET /energy` counts an hour, by roles
/// (energy/roles.rs): each part's energy into it and out of it, its cost,
/// hours and flags, whatever its role; the home's figures hour by hour by
/// the same balance (`balance_hour`), whoever asks (drawn and returned
/// netted across the grid parts, the sun, the batteries, the home's use);
/// without a grid or home part, the top level of the device tree for
/// someone who sees every part; and what the day was priced by. The day's
/// own number and end are the caller's (the day rollup's, [`roll`]). The
/// one way a day is counted: the rollup stores these, and `GET /energy`
/// sums them through the person's view as it does the hours of a running
/// day.
pub(super) fn count_day(w: &Work, i: usize) -> DayDoc {
    let start = w.days[i];
    let a = w.from.max(start);
    let b = w.days.get(i + 1).map_or(w.to, |next| (*next).min(w.to));
    let base = start - start.rem_euclid(HOUR);
    let n = usize::try_from((b - base + HOUR - 1).div_euclid(HOUR)).unwrap_or(0);
    let pricing = w.pricing.as_ref();
    let mut doc = DayDoc {
        format: DAY_FORMAT,
        start,
        end: b,
        hours: u8::try_from(n).unwrap_or(u8::MAX),
        ..DayDoc::default()
    };
    // Each hour's price once.
    let prices: Vec<Option<(f64, bool)>> = (0..n)
        .map(|k| pricing.and_then(|p| p.at(base + k as i64 * HOUR)))
        .collect();
    let slot = |hour: i64| {
        usize::try_from((hour - base).div_euclid(HOUR))
            .ok()
            .filter(|h| *h < n)
    };
    let price_of = |hour: i64| {
        slot(hour)
            .and_then(|k| prices.get(k).copied())
            .unwrap_or_else(|| pricing.and_then(|p| p.at(hour)))
    };
    let mut hours: Vec<HourDay> = (0..n)
        .map(|k| HourDay {
            start: base + k as i64 * HOUR,
            price: prices[k].map(|(p, _)| p),
            ..HourDay::default()
        })
        .collect();
    let (ins, outs) = super::ins_outs(w, a, b, |_| false);
    // Each part's figures, whatever its role, and each part's cost by hour.
    let mut costs: Vec<BTreeMap<i64, f64>> = Vec::with_capacity(w.parts.len());
    for (k, (c, _)) in w.parts.iter().enumerate() {
        let estimate = c.how.estimated();
        let mut pd = PartDay {
            device: c.device.clone(),
            part: c.part.clone(),
            value: c.value.unwrap_or_default(),
            role: c.role.as_str().to_owned(),
            ..PartDay::default()
        };
        let mut by_hour = BTreeMap::new();
        for (&hour, &e) in &ins[k] {
            // An hour without energy costs nothing, whatever its price.
            if e <= 0.0 {
                continue;
            }
            let price = price_of(hour);
            match price {
                Some((_, true)) => doc.fallback_hours |= bit(base, hour),
                None if pricing.is_some() => doc.unpriced_hours |= bit(base, hour),
                _ => {}
            }
            let c_h = price.map_or(0.0, |(p, _)| {
                let (x, by_quarters) = hour_cost(w, c, hour, e, p);
                if by_quarters {
                    pd.quarter_hours |= bit(base, hour);
                }
                x
            });
            pd.hours |= bit(base, hour);
            if estimate {
                pd.estimated_wh += e;
            } else {
                pd.measured_wh += e;
            }
            by_hour.insert(hour, c_h);
        }
        pd.exported_wh = outs[k].values().sum();
        if pricing.is_some() {
            pd.cost = Some(by_hour.values().sum());
        }
        costs.push(by_hour);
        let mut flags: BTreeMap<&'static str, u32> = BTreeMap::new();
        for (hour, bits) in w
            .flags
            .get(k)
            .into_iter()
            .flat_map(|f| f.range(super::span(a, b)))
        {
            for word in history::flag_words(*bits) {
                *flags.entry(word).or_default() |= bit(base, *hour);
            }
        }
        pd.flags = flags.into_iter().map(|(w, m)| (w.to_owned(), m)).collect();
        if pd.hours != 0 || pd.exported_wh > 0.0 || !pd.flags.is_empty() {
            doc.parts.push(pd);
        }
    }
    // The top level of the device tree for someone who sees every part.
    let st = super::Structure::of(&w.parts);
    let in_tree: Vec<usize> = (0..w.parts.len()).filter(|&k| w.parts[k].0.role.uses()).collect();
    let nodes: Vec<roles::Node> = in_tree
        .iter()
        .map(|&k| {
            let c = &w.parts[k].0;
            roles::Node {
                at: roles::PartRef::new(&c.device, &c.part),
                parent: c.parent.as_ref().map(|p| st.meters.resolve(p)),
                hours: ins[k]
                    .iter()
                    .filter(|(_, e)| **e > 0.0)
                    .map(|(t, e)| (*t, *e))
                    .collect(),
                estimated: c.how.estimated(),
            }
        })
        .collect();
    let end = roles::hour_of((b - 1).max(a));
    let levels = roles::Tree::of(&nodes, &st.swaps).view(&vec![true; nodes.len()], end);
    let mut top_cost = vec![0.0; n];
    for (x, node) in nodes.iter().enumerate() {
        for (y, &(hour, e)) in node.hours.iter().enumerate() {
            let Some(h) = slot(hour).filter(|_| levels[x].top.get(y).copied().unwrap_or(true)) else {
                continue;
            };
            if node.estimated {
                hours[h].estimated_wh += e;
            } else {
                hours[h].measured_wh += e;
            }
            top_cost[h] += costs[in_tree[x]].get(&hour).copied().unwrap_or(0.0);
        }
    }
    // The home's figures by its roles, whoever asks.
    let nesting = st.nesting();
    let rp = super::RoleParts::of(&w.parts);
    let with_grid = !rp.grid.is_empty();
    let with_home = !with_grid && !rp.homes.is_empty();
    let credit = with_grid
        && w.export
            .as_ref()
            .is_some_and(|x| x.kind(&x.local_days(&[start])).is_some());
    let mut drawn: Vec<(i64, f64)> = Vec::new();
    for (h, x) in hours.iter_mut().enumerate() {
        if !(with_grid || with_home) {
            x.home_wh = x.measured_wh + x.estimated_wh;
            if pricing.is_some() {
                x.cost = Some(top_cost[h]);
            }
            continue;
        }
        let f = super::balance_hour(w, &rp, &nesting, x.start, &ins, &outs, with_grid);
        x.home_wh = f.used;
        if with_grid {
            x.drawn_wh = Some(f.drawn);
            x.returned_wh = Some(f.returned);
            x.netted = f.netted;
            drawn.push((x.start, f.public));
        }
        if !rp.solar.is_empty() {
            x.produced_wh = Some(f.produced);
        }
        if !rp.battery.is_empty() {
            x.charged_wh = Some(f.charged);
            x.discharged_wh = Some(f.discharged);
        }
        if !rp.homes.is_empty() {
            x.meter_wh = Some(f.meter);
        }
        if pricing.is_some() {
            // The energy drawn's cost, by the quarter hours of the one meter
            // it is where they price it.
            let price = price_of(x.start);
            if f.public > 0.0 {
                match price {
                    Some((_, true)) => doc.fallback_hours |= bit(base, x.start),
                    None => doc.unpriced_hours |= bit(base, x.start),
                    _ => {}
                }
            }
            x.cost = Some(price.map_or(0.0, |(p, _)| {
                if f.public <= 0.0 {
                    return 0.0;
                }
                w.quarters
                    .cost(f.by, x.start, f.public, p)
                    .unwrap_or(f.public / 1000.0 * p)
            }));
        }
        if credit {
            // Returned energy at the hour's export price, a negative price a
            // negative credit.
            x.credit = Some(match f.returned {
                r if r > 0.0 => r / 1000.0 * super::export_price(w, x.start).unwrap_or(0.0),
                _ => 0.0,
            });
        }
    }
    doc.peak_hour = hours
        .iter()
        .map(|x| {
            (
                x.start,
                if with_grid {
                    x.drawn_wh.unwrap_or(0.0)
                } else {
                    x.home_wh
                },
            )
        })
        .filter(|(_, wh)| *wh > 0.0)
        .fold(None, |best: Option<(i64, f64)>, x| match best {
            Some(b) if b.1 >= x.1 => Some(b),
            _ => Some(x),
        });
    doc.home_hours = hours;
    if with_grid {
        doc.low_carbon = w.quarters.low_carbon_sums(&drawn);
    }
    let electricity: Vec<&super::tariffs::Pricing> = pricing.into_iter().chain(w.export.as_ref()).collect();
    if let Some(pr) = electricity.first() {
        let local = pr.local_days(&[start]);
        doc.currency = Some(pr.currency.clone());
        doc.price_kind = pricing.and_then(|p| p.kind(&local)).map(str::to_owned);
        doc.fixed_cost = super::standing_of(&electricity, &[start]).map(|(f, _)| f);
    }
    doc
}

/// The cost of `e` Wh of the part `c` in the hour that starts at `hour`,
/// whose price is `price` per kWh: by its quarter hours where they price
/// it (quarters.rs), else by the hour; with whether its quarter hours did.
/// `GET /energy`'s, the rollup's and the export's one price of an hour.
pub(super) fn hour_cost(w: &Work, c: &Counted, hour: i64, e: f64, price: f64) -> (f64, bool) {
    let by = (c.how == How::Meter)
        .then(|| w.quarters.cost(c.value, hour, e, price))
        .flatten();
    match by {
        Some(x) => (x, true),
        None => (e / 1000.0 * price, false),
    }
}

// ------------------------------------------------------------------ a period summed

/// One part's figures of a closed day, as an answer sums them.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct PartFig {
    pub measured: f64,
    pub estimated: f64,
    /// What came out of it.
    pub out: f64,
    pub cost: f64,
    /// The hours it counted energy in, and those priced by their quarter
    /// hours (masks).
    pub hours: u32,
    pub quarters: u32,
}

/// The home's figures of a closed day, by its roles, whoever asks.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct HomeFig {
    pub used: f64,
    pub drawn: f64,
    pub returned: f64,
    /// What its home parts counted.
    pub meter: f64,
    /// The energy drawn's cost (the home parts' without a grid part).
    pub cost: f64,
    pub credit: f64,
    pub netted: bool,
    /// The sun's, the batteries' in and out: for the months (review A.1).
    pub produced: f64,
    pub charged: f64,
    pub discharged: f64,
}

impl HomeFig {
    /// A day's home figures, its hours' summed in their order.
    pub(super) fn of(hours: &[HourDay]) -> HomeFig {
        let mut f = HomeFig::default();
        for h in hours {
            f.used += h.home_wh;
            f.drawn += h.drawn_wh.unwrap_or(h.home_wh);
            f.returned += h.returned_wh.unwrap_or(0.0);
            f.meter += h.meter_wh.unwrap_or(0.0);
            f.cost += h.cost.unwrap_or(0.0);
            f.credit += h.credit.unwrap_or(0.0);
            f.netted |= h.netted;
            f.produced += h.produced_wh.unwrap_or(0.0);
            f.charged += h.charged_wh.unwrap_or(0.0);
            f.discharged += h.discharged_wh.unwrap_or(0.0);
        }
        f
    }
}

/// The grid's low-carbon sums of one kind over a closed day
/// ([`LowDay`]), its kind and its source by their place among the words of
/// the period's [`Sum`].
#[derive(Debug, Clone, Copy)]
struct LowFig {
    kind: u32,
    source: u32,
    covered_wh: f64,
    low_wh: f64,
    missing: u32,
}

/// A closed day from its document, as small as an answer needs it: each
/// of its parts' figures by the part's place among an answer's parts, the
/// flags of those that hold any; the home's figures, summed over its hours;
/// the hours priced at a fallback and with no price; the grid's low-carbon
/// sums; the day's balance without its parts' names, and their figures by
/// place. No device, part or role name is kept, and no hour.
#[derive(Debug, Clone, Default)]
pub(super) struct DaySum {
    /// By place, in the places' order.
    parts: Vec<(u32, PartFig)>,
    flags: Vec<(u32, Flags)>,
    pub home: HomeFig,
    pub fallback: u32,
    pub unpriced: u32,
    low: Vec<LowFig>,
    /// The day's balance (energy/balance.rs), its `parts` taken out.
    pub balance: Option<super::balance::DayBalance>,
    /// The balance's parts at what the home paid, by place, in the
    /// places' order.
    paid: Vec<(u32, super::balance::Paid)>,
    /// For a closed month from its summary: what is kept of each of its
    /// days ([`MonthDays`]); none for a day.
    month: Option<Box<MonthDays>>,
}

/// What a month's [`DaySum`] keeps of each of its days, for what is
/// counted hour by hour over the parts a person sees: each day's fallback
/// and unpriced masks; each part's hours and quarter hours by day and place
/// (in that order); its flags by day and place; and the day each balance
/// part was first met (beside [`DaySum::paid`]), the order in which an
/// answer meets them.
#[derive(Debug, Clone, Default)]
struct MonthDays {
    fallback: Vec<u32>,
    unpriced: Vec<u32>,
    masks: Vec<(u8, u32, u32, u32)>,
    flags: Vec<(u8, u32, String, u32)>,
    paid_first: Vec<u8>,
}

/// A part's flags of a day: each word with a mask of its hours.
type Flags = Vec<(String, u32)>;

/// The entry of `list` (in the order of its places) at place `k`.
fn at_place<T: Copy>(list: &[(u32, T)], k: usize) -> Option<T> {
    let k = u32::try_from(k).ok()?;
    list.binary_search_by_key(&k, |x| x.0).ok().map(|i| list[i].1)
}

impl DaySum {
    /// Part `k`'s figures of the day; none when it counted nothing.
    pub(super) fn part(&self, k: usize) -> Option<PartFig> {
        at_place(&self.parts, k)
    }

    /// Part `k`'s flags of the day, each word with a mask of its hours.
    pub(super) fn flags(&self, k: usize) -> &[(String, u32)] {
        self.flags
            .iter()
            .find(|x| x.0 as usize == k)
            .map_or(&[], |x| x.1.as_slice())
    }

    /// Part `k`'s energy of the day at what the home paid, with a balance.
    pub(super) fn paid(&self, k: usize) -> Option<super::balance::Paid> {
        self.balance.as_ref()?;
        at_place(&self.paid, k)
    }

    /// The balance's parts at what the home paid, by place, in the order an
    /// answer meets them: a month's by the day each was first met.
    pub(super) fn paid_parts(&self) -> Vec<(usize, &super::balance::Paid)> {
        let mut out: Vec<(u8, usize, &super::balance::Paid)> = self
            .paid
            .iter()
            .enumerate()
            .map(|(j, (k, p))| {
                let first = self.month.as_ref().and_then(|m| m.paid_first.get(j).copied());
                (first.unwrap_or(0), *k as usize, p)
            })
            .collect();
        out.sort_by_key(|x| (x.0, x.1));
        out.into_iter().map(|(_, k, p)| (k, p)).collect()
    }

    /// The days it holds: a month's, else 1.
    pub(super) fn len(&self) -> usize {
        self.month.as_ref().map_or(1, |m| m.fallback.len())
    }

    /// Part `k`'s hours and quarter hours on its day `o` (masks).
    pub(super) fn masks(&self, o: usize, k: usize) -> (u32, u32) {
        match &self.month {
            None => self.part(k).map_or((0, 0), |p| (p.hours, p.quarters)),
            Some(m) => {
                let (Ok(o), Ok(k)) = (u8::try_from(o), u32::try_from(k)) else {
                    return (0, 0);
                };
                m.masks
                    .binary_search_by_key(&(o, k), |x| (x.0, x.1))
                    .map_or((0, 0), |i| (m.masks[i].2, m.masks[i].3))
            }
        }
    }

    /// Part `k`'s flags on its day `o`, each word with a mask of its hours.
    pub(super) fn flags_on(&self, o: usize, k: usize) -> Vec<(&str, u32)> {
        match &self.month {
            None => self.flags(k).iter().map(|(w, m)| (w.as_str(), *m)).collect(),
            Some(m) => m
                .flags
                .iter()
                .filter(|x| usize::from(x.0) == o && x.1 as usize == k)
                .map(|x| (x.2.as_str(), x.3))
                .collect(),
        }
    }

    /// The hours of its day `o` priced at a fallback, and with no price
    /// (masks).
    pub(super) fn priced_on(&self, o: usize) -> (u32, u32) {
        match &self.month {
            None => (self.fallback, self.unpriced),
            Some(m) => (
                m.fallback.get(o).copied().unwrap_or(0),
                m.unpriced.get(o).copied().unwrap_or(0),
            ),
        }
    }
}

/// Sums added a month at a time, `GET /energy`'s one order of addition:
/// each month's own sum first, from 0, in time order, then the months' in
/// their order. So a month from its summary (its days summed in their
/// order) adds as its days do, to the last bit.
#[derive(Debug, Clone, Copy)]
pub(super) struct ByMonth<const N: usize> {
    total: [f64; N],
    month: [f64; N],
    at: Option<i64>,
}

impl<const N: usize> Default for ByMonth<N> {
    fn default() -> Self {
        ByMonth {
            total: [0.0; N],
            month: [0.0; N],
            at: None,
        }
    }
}

impl<const N: usize> ByMonth<N> {
    /// `x` added in the month `m`; the month that ended with it, if one did,
    /// and its sum.
    pub(super) fn add(&mut self, m: i64, x: [f64; N]) -> Option<(i64, [f64; N])> {
        let ended = if self.at == Some(m) { None } else { self.end() };
        self.at = Some(m);
        for (a, b) in self.month.iter_mut().zip(x) {
            *a += b;
        }
        ended
    }

    /// The month being added ends; it and its sum.
    pub(super) fn end(&mut self) -> Option<(i64, [f64; N])> {
        let m = self.at.take()?;
        let x = std::mem::replace(&mut self.month, [0.0; N]);
        for (t, y) in self.total.iter_mut().zip(x) {
            *t += y;
        }
        Some((m, x))
    }

    /// The sum of every month.
    pub(super) fn sum(mut self) -> [f64; N] {
        self.end();
        self.total
    }
}

/// A period's closed days from their documents ([`DaySum`]), by the place
/// of each part counted for the answer (every part of the home, the person
/// seeing some): the answer applies the person's view to them as to the
/// hours of the rows (energy.rs, `answer_with`).
#[derive(Debug)]
pub(super) struct Sum {
    /// The parts counted, by device and part, with their place and value,
    /// in the names' order: a name's first place.
    index: Vec<(String, String, usize, Option<i64>)>,
    /// The parts counted by a value, by it, in the values' order: a
    /// value's first place.
    by_value: Vec<(i64, usize)>,
    days: Vec<Option<Box<DaySum>>>,
    /// The days a month's [`DaySum`] holds after its first (at its first's
    /// place in `days`).
    within: Vec<bool>,
    /// Each day's local calendar month ([`month_no`]), for the one order of
    /// addition ([`ByMonth`]); empty for one month (a short period).
    months: Vec<i64>,
    /// In a building, each day's (or month's, at its first day) shared
    /// solar, by its place as it was read.
    shared_days: Vec<(usize, super::sharing::Sums)>,
    /// The kinds and sources of the low-carbon sums, each once.
    words: Vec<String>,
    /// In a building, the days' shared solar (energy/sharing.rs), added as
    /// the days are, oldest first.
    shared: Option<super::sharing::Sums>,
    /// For the capacity fee, the days the walk read ([`Asked::peaks`]).
    held: Option<super::capacity::Held>,
}

impl Sum {
    /// For the parts `counted` (in their order) of a period of `n` days
    /// begun.
    pub(super) fn of<'a>(counted: impl Iterator<Item = &'a Counted>, n: usize) -> Sum {
        let mut index: Vec<(String, String, usize, Option<i64>)> = counted
            .enumerate()
            .map(|(k, c)| (c.device.clone(), c.part.clone(), k, c.value))
            .collect();
        // Stable: of a name's places, the first is kept.
        index.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        index.dedup_by(|later, first| later.0 == first.0 && later.1 == first.1);
        let mut by_value: Vec<(i64, usize)> = index.iter().filter_map(|x| Some((x.3?, x.2))).collect();
        by_value.sort_unstable();
        by_value.dedup_by_key(|x| x.0);
        Sum {
            index,
            by_value,
            days: std::iter::repeat_with(|| None).take(n).collect(),
            within: vec![false; n],
            months: Vec::new(),
            shared_days: Vec::new(),
            words: Vec::new(),
            shared: None,
            held: None,
        }
    }

    /// Each of the period's days (their midnights, `days`) by its local
    /// calendar month in `tz`, for the one order of addition.
    pub(super) fn with_months(mut self, tz: &TimeZone, days: &[i64]) -> Sum {
        self.months = days.iter().map(|d| month_no(tz.local_day(*d))).collect();
        self
    }

    /// Whether its days have their months ([`Sum::with_months`]).
    pub(super) fn by_months(&self) -> bool {
        !self.months.is_empty()
    }

    /// Day `i`'s local calendar month ([`Sum::with_months`]); 0 for all
    /// without.
    pub(super) fn month_of(&self, i: usize) -> i64 {
        self.months.get(i).copied().unwrap_or(0)
    }

    /// The closed days the walk read for the capacity fee, taken out.
    pub(super) fn take_held(&mut self) -> Option<super::capacity::Held> {
        self.held.take()
    }

    /// The place and value of the part counted as `device`'s `part`.
    fn place(&self, device: &str, part: &str) -> Option<(usize, Option<i64>)> {
        self.index
            .binary_search_by(|x| (x.0.as_str(), x.1.as_str()).cmp(&(device, part)))
            .ok()
            .map(|i| (self.index[i].2, self.index[i].3))
    }

    /// The place of a word among [`Sum::words`], added once.
    fn word(&mut self, w: &str) -> u32 {
        let i = match self.words.iter().position(|x| x == w) {
            Some(i) => i,
            None => {
                self.words.push(w.to_owned());
                self.words.len() - 1
            }
        };
        u32::try_from(i).unwrap_or(u32::MAX)
    }

    /// Whether day `i` comes from its document, or its month's summary.
    pub(super) fn holds(&self, i: usize) -> bool {
        self.days.get(i).is_some_and(Option::is_some) || self.within.get(i).copied().unwrap_or(false)
    }

    /// Day `i` from its document; a month from its summary at its first
    /// day's place, holding its days ([`DaySum::len`]), the others none.
    pub(super) fn day(&self, i: usize) -> Option<&DaySum> {
        self.days.get(i).and_then(|d| d.as_deref())
    }

    /// A day's low-carbon sums, as its document had them.
    pub(super) fn low_of<'a>(&'a self, d: &'a DaySum) -> impl Iterator<Item = LowDay> + 'a {
        let word = |i: u32| self.words.get(i as usize).cloned().unwrap_or_default();
        d.low.iter().map(move |l| LowDay {
            kind: word(l.kind),
            source: word(l.source),
            covered_wh: l.covered_wh,
            low_wh: l.low_wh,
            missing: l.missing,
        })
    }

    /// The shared solar of the days added, taken out.
    /// The days' shared solar added oldest first, a month at a time.
    pub(super) fn take_shared(&mut self) -> Option<super::sharing::Sums> {
        let mut days = std::mem::take(&mut self.shared_days);
        days.sort_by_key(|x| x.0);
        let mut month: Option<(i64, super::sharing::Sums)> = None;
        for (i, x) in days {
            let m = self.month_of(i);
            if let Some((_, y)) = month.take_if(|(at, _)| *at != m) {
                self.shared.get_or_insert_default().add(&y);
            }
            month.get_or_insert_with(|| (m, Default::default())).1.add(&x);
        }
        if let Some((_, y)) = month {
            self.shared.get_or_insert_default().add(&y);
        }
        self.shared.take()
    }

    /// Every day from the rows: what was added let go of.
    fn clear(&mut self) {
        self.days.iter_mut().for_each(|d| *d = None);
        self.within.iter_mut().for_each(|d| *d = false);
        self.words.clear();
        self.shared = None;
        self.shared_days.clear();
        self.held = None;
    }

    /// The place of a summary's part: by its value id, a value's first;
    /// with none, by its names, among the parts counted with no value (as
    /// a document's part with value 0 met a part of its name).
    fn place_of(&self, key: summary::Key<'_>) -> Option<u32> {
        let k = match key.names {
            None => {
                let j = self.by_value.binary_search_by_key(&key.value, |x| x.0).ok()?;
                self.by_value[j].1
            }
            Some((device, part)) => match self.place(device, part)? {
                (k, None) => k,
                (_, Some(_)) => return None,
            },
        };
        u32::try_from(k).ok()
    }

    /// The place of a summary's part of the balance: by its value id, or
    /// with none, by its names, whatever their value (as a balance's part
    /// was looked up by its name).
    fn paid_place(&self, key: summary::Key<'_>) -> Option<u32> {
        let k = match key.names {
            None => {
                let j = self.by_value.binary_search_by_key(&key.value, |x| x.0).ok()?;
                self.by_value[j].1
            }
            Some((device, part)) => self.place(device, part)?.0,
        };
        u32::try_from(k).ok()
    }

    /// Adds day `i` of the period from its summary `r`: each of its parts
    /// counted here, the home's figures, the balance's parts by place. A
    /// day whose tree changes within it (a meter replaced in it, flagged
    /// `replaced`) is not added: it is answered from its hourly rows, hour
    /// by hour, as a running day is.
    fn add_summary(&mut self, r: summary::Read<'_>, i: usize) {
        if i >= self.days.len() || self.days[i].is_some() || r.replaced {
            return;
        }
        let mut d = DaySum {
            fallback: r.fallback,
            unpriced: r.unpriced,
            home: r.home,
            ..DaySum::default()
        };
        // A place given twice takes the later part, flags with it.
        type Placed<'a> = (u32, PartFig, Vec<(&'a str, u32)>);
        let mut parts: Vec<Placed<'_>> = Vec::with_capacity(r.parts.len());
        for p in r.parts {
            if let Some(k) = self.place_of(p.key) {
                parts.push((k, p.fig, p.flags));
            }
        }
        parts.sort_by_key(|x| x.0);
        for (k, f, flags) in parts {
            if d.parts.last().is_some_and(|x| x.0 == k) {
                d.parts.pop();
                d.flags.retain(|x| x.0 != k);
            }
            d.parts.push((k, f));
            if !flags.is_empty() {
                d.flags
                    .push((k, flags.into_iter().map(|(w, m)| (w.to_owned(), m)).collect()));
            }
        }
        for (kind, source, covered_wh, low_wh, missing) in r.low {
            let (kind, source) = (self.word(kind), self.word(source));
            d.low.push(LowFig {
                kind,
                source,
                covered_wh,
                low_wh,
                missing,
            });
        }
        if let Some((b, paid)) = r.balance {
            // A name's first part of the balance, as it was looked up.
            for (key, x) in paid {
                if let Some(k) = self.paid_place(key) {
                    d.paid.push((k, summary::paid_figures(&x)));
                }
            }
            d.paid.sort_by_key(|x| x.0);
            d.paid.dedup_by_key(|x| x.0);
            d.balance = Some(b);
        }
        if let Some(x) = r.shared {
            self.shared_days.push((i, x));
        }
        self.days[i] = Some(Box::new(d));
    }

    /// Adds the month of `r` at the place `i` of its first day, its days
    /// the places from `i` on: as [`Sum::add_summary`] adds each of its
    /// days, their figures summed.
    fn add_month(&mut self, r: summary::MonthRead<'_>, i: usize) {
        let n = r.fallback.len();
        if n == 0 || i + n > self.days.len() || (i..i + n).any(|j| self.holds(j)) {
            return;
        }
        let mut m = MonthDays {
            fallback: r.fallback,
            unpriced: r.unpriced,
            ..MonthDays::default()
        };
        let mut d = DaySum {
            home: r.home,
            ..DaySum::default()
        };
        for p in r.parts {
            let Some(k) = self.place_of(p.key) else { continue };
            d.parts.push((k, p.fig));
            m.masks.extend(p.masks.into_iter().map(|(o, h, q)| (o, k, h, q)));
            m.flags
                .extend(p.flags.into_iter().map(|(w, o, x)| (o, k, w.to_owned(), x)));
        }
        d.parts.sort_by_key(|x| x.0);
        m.masks.sort_unstable_by_key(|x| (x.0, x.1));
        m.flags.sort_by_key(|x| (x.0, x.1));
        for (kind, source, covered_wh, low_wh, missing) in r.low {
            let (kind, source) = (self.word(kind), self.word(source));
            d.low.push(LowFig {
                kind,
                source,
                covered_wh,
                low_wh,
                missing,
            });
        }
        if let Some((b, paid)) = r.balance {
            let mut placed: Vec<(u32, super::balance::Paid, u8)> = paid
                .into_iter()
                .filter_map(|(key, x, first)| Some((self.paid_place(key)?, summary::paid_figures(&x), first)))
                .collect();
            placed.sort_by_key(|x| x.0);
            placed.dedup_by_key(|x| x.0);
            d.paid = placed.iter().map(|x| (x.0, x.1)).collect();
            m.paid_first = placed.iter().map(|x| x.2).collect();
            d.balance = Some(b);
        }
        if let Some(x) = r.shared {
            self.shared_days.push((i, x));
        }
        d.month = Some(Box::new(m));
        self.days[i] = Some(Box::new(d));
        for j in i + 1..i + n {
            self.within[j] = true;
        }
    }

    /// Adds day `i` from its document, through its summary.
    #[cfg(test)]
    pub(super) fn add(&mut self, doc: DayDoc, i: usize) {
        let bytes = summary::write(&doc);
        if let Some(r) = summary::read(&bytes) {
            self.add_summary(r, i);
        }
    }
}

/// The days of one period that may come from their documents: those it
/// holds whole that ended by the instant its figures run to, each with its
/// local day, its place and its midnight.
pub(super) struct Asked {
    days: Vec<(i64, usize, i64)>,
    /// The capacity fee is asked for the period: each document's peaks
    /// are kept as it is read ([`super::capacity::Held`]).
    peaks: bool,
    /// The whole months among `days` that may come from their summaries:
    /// each one's first local day, and the place in `days` of its first
    /// and its days.
    months: Vec<(i64, usize, usize)>,
}

impl Asked {
    /// Of a period from `from` to `to` whose figures run to `until`, with
    /// the midnights of its days begun `days`; `peaks` for a period with a
    /// capacity fee. With `months`, a period answered by month, its whole
    /// months come from their summaries, but for a month a part's
    /// replacement takes effect within (at one of `swaps`, after its first
    /// midnight and before its end), whose days count by a tree that
    /// changes: it is summed from its days.
    pub(super) fn of(
        tz: &TimeZone,
        (from, to): (i64, i64),
        until: i64,
        days: &[i64],
        (peaks, months, swaps): (bool, bool, &[i64]),
    ) -> Asked {
        let days: Vec<(i64, usize, i64)> = days
            .iter()
            .enumerate()
            .filter_map(|(i, start)| {
                let day = tz.local_day(*start);
                let end = periods::midnight(tz, day + 1);
                (*start >= from && end <= to && end <= until).then_some((day, i, *start))
            })
            .collect();
        let mut whole = Vec::new();
        let mut k = 0;
        while months && k < days.len() {
            let (first, last) = super::capacity::month_of(days[k].0);
            let n = usize::try_from(last - first + 1).unwrap_or(0);
            let run = days[k..]
                .iter()
                .take_while(|x| x.0 <= last)
                .enumerate()
                .all(|(j, x)| x.0 == days[k].0 + j as i64 && x.1 == days[k].1 + j);
            let held = days[k..].iter().take_while(|x| x.0 <= last).count();
            let (a, z) = (days[k].2, periods::midnight(tz, last + 1));
            if days[k].0 == first && held == n && run && !swaps.iter().any(|t| *t > a && *t < z) {
                whole.push((first, k, n));
            }
            k += held.max(1);
        }
        Asked {
            days,
            peaks,
            months: whole,
        }
    }
}

/// Adds to each of `sums` the days of its period (`asks`) that have a
/// document valid for them, read through a read-only connection off the
/// database thread, one document at a time. A file that cannot be read is
/// said in the log and adds no day: the hourly rows give them all.
pub(super) async fn from_documents(
    core: &Arc<Core>,
    home: &str,
    asks: Vec<Asked>,
    sums: Vec<Sum>,
) -> Result<Vec<Sum>, ApiError> {
    if asks.iter().all(|a| a.days.is_empty()) {
        return Ok(sums);
    }
    let path = core.cfg.data_dir.join("stats.db");
    let home = home.to_owned();
    #[cfg(test)]
    let counted = super::quarters::tests::counting::on();
    let (mut sums, read) = tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        super::quarters::tests::counting::here(counted);
        let mut sums = sums;
        let r = (|| {
            let c = crate::db::open_read(&path)?;
            for (a, sum) in asks.iter().zip(sums.iter_mut()) {
                let (Some(first), Some(last)) = (a.days.first(), a.days.last()) else {
                    continue;
                };
                let mut held = a.peaks.then(|| super::capacity::Held {
                    range: (first.0, last.0),
                    ..Default::default()
                });
                // The whole months from their summaries, then the days
                // around and between them from theirs.
                let mut covered = vec![false; a.days.len()];
                if let (Some(m0), Some(m1)) = (a.months.first(), a.months.last()) {
                    let end = periods::month_end(m1.0) + 1;
                    each_month(&c, &home, m0.0..end, |month, peaks, blob| {
                        let Ok(j) = a.months.binary_search_by_key(&month, |x| x.0) else {
                            return Ok(());
                        };
                        let (_, k, n) = a.months[j];
                        if let Some(r) = summary::read_month(blob)
                            && r.start == a.days[k].2
                            && r.fallback.len() == n
                        {
                            sum.add_month(r, a.days[k].1);
                            covered[k..k + n].iter_mut().for_each(|x| *x = true);
                            if let Some(h) = held.as_mut() {
                                h.months.insert(month, peaks);
                            }
                        }
                        Ok(())
                    })?;
                }
                let mut k = 0;
                while k < a.days.len() {
                    if covered[k] {
                        k += 1;
                        continue;
                    }
                    let z = (k..a.days.len()).find(|&j| covered[j]).unwrap_or(a.days.len());
                    each_summary(&c, &home, a.days[k].0..a.days[z - 1].0 + 1, |day, peaks, blob| {
                        if let Some(h) = held.as_mut() {
                            h.days.insert(day, super::capacity::DayPeaks::from_columns(peaks));
                        }
                        if let Ok(k) = a.days.binary_search_by_key(&day, |x| x.0)
                            && !covered[k]
                            && let Some(r) = summary::read(blob)
                            && a.days[k].2 == r.start
                        {
                            sum.add_summary(r, a.days[k].1);
                        }
                        Ok(())
                    })?;
                    k = z;
                }
                sum.held = held;
            }
            Ok::<(), String>(())
        })();
        #[cfg(test)]
        super::quarters::tests::counting::here(false);
        (sums, r)
    })
    .await
    .map_err(|x| ApiError::internal(x.to_string()))?;
    if let Err(x) = read {
        tracing::warn!(
            "energy: the day documents could not be read, so the days are worked out from the hourly rows: {x}"
        );
        sums.iter_mut().for_each(Sum::clear);
    }
    Ok(sums)
}

// ------------------------------------------------------------------ the rollup

/// A home's running hour of a meter keeps its day open for this long from
/// the hour's start: a meter that reports every few minutes ends its hour
/// with its next reading; one silent longer lets the day close, and its
/// hour, written later, makes the day again ([`late`]).
const OPEN_FOR: i64 = 2 * HOUR;

/// The start of the oldest hour of `values` that waits in the history (not
/// written yet) at `now`: an hour that ended, an hour of time on, or a
/// meter's running hour begun less than [`OPEN_FOR`] ago.
pub(super) fn oldest_waiting(h: &History, values: &[i64], now: i64) -> Option<i64> {
    let mut oldest: Option<i64> = None;
    let mut see = |t: i64| oldest = Some(oldest.map_or(t, |o| o.min(t)));
    for v in values {
        let u = h.unwritten(*v, true);
        for r in &u.ended {
            see(r.start);
        }
        if let Some(r) = u.running.filter(|r| now < r.start + OPEN_FOR) {
            see(r.start);
        }
        for r in h.on_time_rows(*v, now) {
            // The hour that runs is counted up to now.
            if r.start + HOUR <= now {
                see(r.start);
            }
        }
    }
    oldest
}

/// The 5-minute rows of the value `?3` that start from `?4` to before `?5`,
/// in the quarter hours `?1` to `?2` that `stat_5min` holds: its sums.
pub(super) fn fives(
    stats: &Connection,
    value: i64,
    from: i64,
    to: i64,
) -> Result<BTreeMap<i64, f64>, String> {
    let mut st = stats.prepare_cached(&super::quarters::fives_sql()).map_err(e)?;
    let (lo, hi) = (
        from.div_euclid(crate::db::FIVE_BUCKET),
        (to - 1).div_euclid(crate::db::FIVE_BUCKET),
    );
    let rows = st
        .query_map(params![lo, hi, value, from, to], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<f64>>(2)?))
        })
        .map_err(e)?;
    let mut out = BTreeMap::new();
    for row in rows {
        let (start, sum) = row.map_err(e)?;
        if let Some(x) = sum.filter(|x| x.is_finite()) {
            out.insert(start, x.max(0.0));
        }
    }
    Ok(out)
}

/// What only a day's 5-minute rows give: the profile, the energy drawn by
/// quarter hour and its peak, and the lowest 5-minute power.
struct Fives {
    profile: ProfileDay,
    drawn_quarters: Vec<Option<f64>>,
    peak_quarter: Option<(i64, f64)>,
    lowest_5min_w: Option<f64>,
}

/// The slots of a day from `start` to `end`.
fn slots(start: i64, end: i64) -> usize {
    usize::try_from((end - start) / FIVE).unwrap_or(0)
}

/// [`Fives`] of a home's day `doc` (its figures, for the estimated parts'
/// hours) from the 5-minute rows of its parts (`w`'s) up to `until`, with
/// those the history holds not written yet (`newer`, by value) in place of
/// the stored ones, by roles (energy/roles.rs): `grid` the energy drawn,
/// netted across the grid parts at their top level (each way on its own
/// with `phases_apart`), and `home` the balance (with the sun, the
/// batteries and the cars); in a home with no grid part, `home` its home
/// parts', else the measured parts' at the top of the tree together; a
/// helper on a part with a meter of its own counts until the meter's first
/// hour. The quarter hours drawn and their peak, from the netted grid.
fn fives_of(
    stats: &Connection,
    newer: &HashMap<i64, Vec<StatRow>>,
    w: &Work,
    doc: &DayDoc,
    until: i64,
) -> Result<Fives, String> {
    let (start, end) = (doc.start, doc.end);
    let n = slots(start, end);
    let to = end.min(until);
    let slot = |t: i64| usize::try_from((t - start) / FIVE).ok().filter(|k| *k < n);
    // A value's 5-minute energy by slot, of a part counted until `stop`.
    let rows_of = |v: Option<i64>, stop: Option<i64>| -> Result<Vec<Option<f64>>, String> {
        let mut by: Vec<Option<f64>> = vec![None; n];
        let Some(v) = v else { return Ok(by) };
        let mut rows = fives(stats, v, start, to)?;
        for r in newer.get(&v).into_iter().flatten() {
            if r.start >= start && r.start < to {
                match r.sum.filter(|x| x.is_finite()) {
                    Some(x) => rows.insert(r.start, x.max(0.0)),
                    None => rows.remove(&r.start),
                };
            }
        }
        for (t, x) in rows {
            if stop.is_some_and(|s| t >= s) {
                continue;
            }
            if let Some(k) = slot(t) {
                by[k] = Some(by[k].unwrap_or(0.0) + x);
            }
        }
        Ok(by)
    };
    // Each part's way in and out, by slot.
    let stop_of = |c: &Counted| -> Result<Option<i64>, String> {
        match c.until_meter {
            // Its own first hour, not one brought in.
            Some(m) => super::brought::first_counted(stats, m),
            None => Ok(None),
        }
    };
    let st = super::Structure::of(&w.parts);
    let nesting = st.nesting();
    let rp = super::RoleParts::of(&w.parts);
    // Each role's top level at the day's start: its tree does not change
    // within a day kept (a day with a replacement is made from its rows).
    let top = |k: &&usize| !nesting.inside(**k, start);
    // Each part's way in and out, by slot.
    type Ways = Vec<(Vec<Option<f64>>, Vec<Option<f64>>)>;
    let ways = |ks: &[usize]| -> Result<Ways, String> {
        ks.iter()
            .filter(top)
            .map(|&k| {
                let c = &w.parts[k].0;
                let stop = stop_of(c)?;
                Ok((rows_of(c.value, stop)?, rows_of(c.out, stop)?))
            })
            .collect()
    };
    // A part's way at slot `j`: a way with no row is 0 while the other way
    // has one; with neither, the slot is not known.
    let add = |list: &Ways, j: usize, out: bool| -> Option<f64> {
        list.iter()
            .map(|(i, o)| {
                let (x, y) = if out { (o[j], i[j]) } else { (i[j], o[j]) };
                x.or(y.map(|_| 0.0))
            })
            .sum()
    };
    let mut streams: BTreeMap<String, Vec<Option<f32>>> = BTreeMap::new();
    let watts = |wh: f64| (wh * (HOUR / FIVE) as f64) as f32;
    let (mut drawn_quarters, mut peak_quarter, mut lowest) = (Vec::new(), None, None);
    let mut home: Vec<Option<f64>> = vec![None; n];
    if !rp.grid.is_empty() {
        let grid = ways(&rp.grid)?;
        let (solar, battery, chargers) = (ways(&rp.solar)?, ways(&rp.battery)?, ways(&rp.chargers)?);
        let mut drawn: Vec<Option<f64>> = vec![None; n];
        for j in 0..n {
            let (Some(d), Some(r)) = (add(&grid, j, false), add(&grid, j, true)) else {
                continue;
            };
            // Netted by the step across several grid parts, each way on its
            // own with phases apart; one grid part's ways as its meter
            // counted them, as its hours are.
            let (d, r) = if w.apart || grid.len() < 2 {
                (d, r)
            } else {
                ((d - r).max(0.0), (r - d).max(0.0))
            };
            drawn[j] = Some(d);
            let f = super::Flows {
                drawn: d,
                returned: r,
                produced: add(&solar, j, true).unwrap_or(0.0),
                charged: add(&battery, j, false).unwrap_or(0.0),
                discharged: add(&battery, j, true).unwrap_or(0.0),
                from_car: add(&chargers, j, true).unwrap_or(0.0),
            };
            home[j] = Some(f.home());
        }
        // By quarter hour, from the quarter its midnight is in.
        let q0 = start - start.rem_euclid(QUARTER);
        let nq = usize::try_from((end - q0 + QUARTER - 1) / QUARTER).unwrap_or(0);
        drawn_quarters = vec![None; nq];
        for (j, x) in drawn.iter().enumerate() {
            if let Some(x) = x {
                let t = start + j as i64 * FIVE;
                let q = usize::try_from((t - q0) / QUARTER)
                    .unwrap_or(0)
                    .min(nq.saturating_sub(1));
                drawn_quarters[q] = Some(drawn_quarters[q].unwrap_or(0.0) + x);
            }
        }
        // None for a quarter hour with no figure; empty with none.
        if drawn_quarters.iter().all(Option::is_none) {
            drawn_quarters = Vec::new();
        }
        peak_quarter = drawn_quarters
            .iter()
            .enumerate()
            .filter_map(|(q, x)| x.map(|x| (q0 + q as i64 * QUARTER, x)))
            .filter(|(_, x)| *x > 0.0)
            .fold(None, |best: Option<(i64, f64)>, x| match best {
                Some(b) if b.1 >= x.1 => Some(b),
                _ => Some(x),
            });
        streams.insert("grid".into(), drawn.iter().map(|x| x.map(watts)).collect());
    } else {
        // The home parts', else the measured parts at the top of the tree.
        let list: Vec<usize> = if rp.homes.is_empty() {
            let in_tree: Vec<usize> = (0..w.parts.len())
                .filter(|&k| w.parts[k].0.role.uses() && w.parts[k].0.how == How::Meter)
                .collect();
            in_tree
                .into_iter()
                .filter(|&k| {
                    let c = &w.parts[k].0;
                    c.parent.is_none()
                        || !w.parts.iter().any(|(x, _)| {
                            c.parent.as_ref().is_some_and(|p| {
                                st.meters.resolve(p) == roles::PartRef::new(&x.device, &x.part)
                            })
                        })
                })
                .collect()
        } else {
            rp.homes.clone()
        };
        let meters: Vec<Vec<Option<f64>>> = list
            .iter()
            .filter(top)
            .map(|&k| {
                let c = &w.parts[k].0;
                rows_of(c.value, stop_of(c)?)
            })
            .collect::<Result<_, _>>()?;
        let meters: Vec<Vec<Option<f64>>> = meters
            .into_iter()
            .filter(|by| by.iter().any(Option::is_some))
            .collect();
        if !meters.is_empty() {
            for j in 0..n {
                home[j] = meters.iter().map(|by| by[j]).sum();
            }
        }
    }
    if home.iter().any(Option::is_some) {
        lowest = home
            .iter()
            .flatten()
            .map(|x| watts(*x))
            .reduce(f32::min)
            .map(f64::from);
        streams.insert("home".into(), home.iter().map(|x| x.map(watts)).collect());
    }
    if w.parts.iter().any(|(c, _)| c.how.estimated()) {
        let base = start - start.rem_euclid(HOUR);
        let est: Vec<Option<f32>> = (0..n)
            .map(|j| {
                let t = start + j as i64 * FIVE;
                (t < to)
                    .then(|| {
                        let k = usize::try_from((t - base) / HOUR).ok()?;
                        doc.home_hours.get(k).map(|x| x.estimated_wh as f32)
                    })
                    .flatten()
            })
            .collect();
        streams.insert("estimated".into(), est);
    }
    Ok(Fives {
        profile: ProfileDay {
            format: PROFILE_FORMAT,
            day: doc.day,
            start,
            slot_minutes: 5,
            streams,
        },
        drawn_quarters,
        peak_quarter,
        lowest_5min_w: lowest,
    })
}

/// A document's figures rounded for keeping: energy to 0.0001 Wh, money
/// to 0.0000001, so that its text holds no float's noise.
fn rounded(mut d: DayDoc) -> DayDoc {
    let r = |x: f64, k: f64| (x * k).round() / k;
    let (wh, money) = (1e4, 1e7);
    for p in &mut d.parts {
        p.measured_wh = r(p.measured_wh, wh);
        p.estimated_wh = r(p.estimated_wh, wh);
        p.exported_wh = r(p.exported_wh, wh);
        p.cost = p.cost.map(|c| r(c, money));
    }
    for h in &mut d.home_hours {
        h.measured_wh = r(h.measured_wh, wh);
        h.estimated_wh = r(h.estimated_wh, wh);
        h.home_wh = r(h.home_wh, wh);
        h.drawn_wh = h.drawn_wh.map(|x| r(x, wh));
        h.returned_wh = h.returned_wh.map(|x| r(x, wh));
        h.produced_wh = h.produced_wh.map(|x| r(x, wh));
        h.charged_wh = h.charged_wh.map(|x| r(x, wh));
        h.discharged_wh = h.discharged_wh.map(|x| r(x, wh));
        h.meter_wh = h.meter_wh.map(|x| r(x, wh));
        h.credit = h.credit.map(|c| r(c, money));
        h.cost = h.cost.map(|c| r(c, money));
    }
    for q in d.drawn_quarters.iter_mut().flatten() {
        *q = r(*q, wh);
    }
    d.fixed_cost = d.fixed_cost.map(|c| r(c, money));
    d.peak_hour = d.peak_hour.map(|(t, x)| (t, r(x, wh)));
    d.peak_quarter = d.peak_quarter.map(|(t, x)| (t, r(x, wh)));
    d.lowest_5min_w = d.lowest_5min_w.map(|x| r(x, 1e3));
    for l in &mut d.low_carbon {
        l.covered_wh = r(l.covered_wh, wh);
        l.low_wh = r(l.low_wh, wh);
    }
    d
}

/// Makes, or makes again, at most one calendar month of `home`'s
/// documents, oldest first, on the database thread at `now` (one call of
/// the rollup, [`roll`]): from the home's mark, else from the day after its
/// newest document, else from its first statistics, up to its last local
/// day that has ended, stopping before a day an hour of which still waits
/// in the history. Each day is counted as `GET /energy` counts it
/// ([`count_day`]), with what its 5-minute rows give while they are kept,
/// carried over from the stored day once they are gone. The mark moves on
/// past the month made, and goes once the last day is made. Whether more
/// waits to be made.
pub(crate) fn step(core: &Core, dbs: &crate::db::Dbs, home: &str, now: i64) -> Result<bool, String> {
    let stats = &dbs.stats;
    let tz = {
        let m = lock(&core.model);
        if !m.is_home(home) {
            return Ok(false);
        }
        m.tz_of(home).clone()
    };
    let last = tz.local_day(now) - 1;
    let mut mark = mark_of(stats, home)?;
    let newest: Option<i64> = stats
        .prepare_cached(&newest_sql())
        .and_then(|mut st| {
            st.query_row(params![i64::MIN, last, home], |r| r.get(0))
                .optional()
        })
        .map_err(e)?;
    // Days kept at another format (or without their summary): every day
    // made again, as for a change that every day rests on.
    if mark.is_none()
        && let Some(n) = newest
        && !summary_current(stats, home, n)?
    {
        redo_from(dbs, home, i64::MIN)?;
        mark = Some(i64::MIN);
    }
    if mark.is_none() && newest == Some(last) {
        return Ok(false);
    }
    let s = Setup::home(&lock(&core.model), home);
    let values = s.values();
    let Some(first) = first_day(stats, &tz, &values)? else {
        if mark.is_some() {
            crate::db::exec_cached(stats, UNMARK_SQL, [home]).map_err(e)?;
        }
        return Ok(false);
    };
    let from = mark
        .unwrap_or(i64::MAX)
        .min(newest.map_or(first, |d| d + 1))
        .max(first);
    if from > last {
        if mark.is_some() {
            crate::db::exec_cached(stats, UNMARK_SQL, [home]).map_err(e)?;
        }
        return Ok(false);
    }
    let mut to = periods::month_end(from).min(last);
    // A day an hour of which waits in the history stays open.
    let waiting = oldest_waiting(&lock(&core.history), &values, now);
    if let Some(t) = waiting.filter(|t| *t < periods::midnight(&tz, to + 1)) {
        let open = tz.local_day(t).max(from);
        if open <= from {
            return Ok(false);
        }
        to = open - 1;
    }
    let midnights: Vec<i64> = (from..=to).map(|d| periods::midnight(&tz, d)).collect();
    let span = (midnights[0], periods::midnight(&tz, to + 1));
    let apart = super::roles_api::phases_apart(&dbs.home, home)?;
    let mut w = super::work_of(core, stats, &s, midnights.clone(), span, (now, apart))?;
    // The balance carried from the day before (energy/balance.rs).
    let mut carry = super::balance::rollup(core, dbs, &s, &mut w, span, now)?;
    // In a building, the shares of its sun and common use (energy/sharing.rs).
    let (shares, shared_days) =
        super::sharing::shares_on(core, dbs, home, &midnights, span, now, &|_| false)?;
    w.shared = shares;
    let common = super::sharing::common_home(&lock(&core.model)).is_some_and(|c| c == home);
    let kept = history::five_min_kept_from(now);
    // The month's days, their summaries and the month's summary, whole.
    whole(stats, || {
        let mut write_doc = stats.prepare_cached(WRITE_DOC_SQL).map_err(e)?;
        let mut write_sum = stats.prepare_cached(WRITE_SUM_SQL).map_err(e)?;
        let mut write_profile = stats.prepare_cached(WRITE_PROFILE_SQL).map_err(e)?;
        for (i, day) in (from..=to).enumerate() {
            let mut doc = count_day(&w, i);
            doc.balance = super::balance::day_of(&w, i, &mut carry);
            doc.shared = shared_days
                .get(i)
                .cloned()
                .flatten()
                .map(|x| x.for_home(home, common));
            doc.day = day;
            doc.end = midnights.get(i + 1).copied().unwrap_or(span.1);
            doc.grid_parts = grid_sig(&w);
            let old = carried_of(stats, home, day)?.filter(|o| o.start == doc.start);
            // What its 5-minute rows give while they are kept; carried over
            // from the stored day once they are gone (none of them left).
            let fresh = match &old {
                Some(_) if doc.start < kept => None,
                _ => Some(fives_of(stats, &HashMap::new(), &w, &doc, doc.end)?),
            };
            let figures = |f: &Fives| f.profile.streams.values().any(|s| s.iter().any(Option::is_some));
            match (fresh, old) {
                (Some(f), old) if figures(&f) || old.is_none() => {
                    // A profile with no figure is not kept.
                    let keep = figures(&f);
                    doc.drawn_quarters = f.drawn_quarters;
                    doc.peak_quarter = f.peak_quarter;
                    doc.lowest_5min_w = f.lowest_5min_w;
                    if keep {
                        let bytes = serde_json::to_vec(&f.profile).map_err(|x| x.to_string())?;
                        write_profile.execute(params![day, home, bytes]).map_err(e)?;
                    }
                }
                (_, Some(old)) => carried(&mut doc, &old),
                (_, None) => {}
            }
            let bytes = serde_json::to_vec(&rounded(doc)).map_err(|x| x.to_string())?;
            write_doc.execute(params![day, home, bytes]).map_err(e)?;
            // Its summary, of the document as it reads back.
            let back: DayDoc = serde_json::from_slice(&bytes).map_err(|x| x.to_string())?;
            let [hour, quarter, peak] = summary::peak_columns(&back);
            write_sum
                .execute(params![
                    day,
                    home,
                    DAY_FORMAT,
                    hour.map(|x| x.0),
                    hour.map(|x| x.1),
                    quarter.map(|x| x.0),
                    quarter.map(|x| x.1),
                    peak.map(|x| x.0),
                    peak.map(|x| x.1),
                    summary::write(&back),
                ])
                .map_err(e)?;
        }
        // The month of the days made, summed again from its days.
        month_again(stats, home, from, to)
    })?;
    // The usual's days kept from them on (energy/usual_days.rs).
    lock(&core.history).usual_days.made(home, from);
    // The sessions in the days made, worked out with them (energy/sessions.rs).
    super::sessions::redo(core, dbs, &s, span, now)?;
    if let Some(m) = mark
        && m <= to
    {
        if to >= last {
            crate::db::exec_cached(stats, UNMARK_SQL, [home]).map_err(e)?;
        } else {
            crate::db::exec_cached(stats, MOVE_MARK_SQL, params![home, to + 1]).map_err(e)?;
        }
    }
    Ok(to < last)
}

/// A home's local days `days` worked out from the rows as the rollup makes
/// them, up to `now`, with those the history holds not written yet, and
/// their quarter hours drawn from the 5-minute rows (the grid parts' not
/// written yet among them): the capacity fee's days with no document
/// (capacity.rs), which read only the energy drawn, hour by hour and
/// quarter hour by quarter hour. So no price is read, nor the quarter
/// hours that price a part's energy, nor the low-carbon shares, and the
/// days hold no cost; and only the grid parts are counted, whose energy
/// alone the energy drawn is (netted as `grid.drawn_wh` nets it, by hour
/// and by 5-minute step): the days hold no other part. Nothing is stored.
pub(super) fn from_rows(
    core: &Core,
    dbs: &crate::db::Dbs,
    home: &str,
    days: Range<i64>,
    now: i64,
) -> Result<Vec<DayDoc>, String> {
    let (s, tz) = {
        let m = lock(&core.model);
        let mut s = Setup::home(&m, home);
        s.tariffs = None;
        s.mix = Vec::new();
        s.media = Vec::new();
        s.found.counted.retain(|c| c.role == roles::Role::Grid);
        (s, m.tz_of(home).clone())
    };
    let midnights: Vec<i64> = days
        .clone()
        .map(|d| periods::midnight(&tz, d))
        .take_while(|t| *t <= now)
        .collect();
    let Some(&first) = midnights.first() else {
        return Ok(Vec::new());
    };
    let end = periods::midnight(&tz, days.end);
    let apart = super::roles_api::phases_apart(&dbs.home, home)?;
    let w = super::work_of(
        core,
        &dbs.stats,
        &s,
        midnights.clone(),
        (first, end),
        (now, apart),
    )?;
    // The grid parts' 5-minute rows not written yet, the running one with
    // them.
    let newer: HashMap<i64, Vec<StatRow>> = {
        let h = lock(&core.history);
        s.counted()
            .iter()
            .filter(|c| c.role == roles::Role::Grid)
            .flat_map(|c| c.value.into_iter().chain(c.out))
            .map(|v| {
                let u = h.unwritten(v, false);
                (v, u.ended.into_iter().chain(u.running).collect())
            })
            .collect()
    };
    let mut out = Vec::with_capacity(midnights.len());
    for (i, day) in days.take(midnights.len()).enumerate() {
        let mut doc = count_day(&w, i);
        doc.day = day;
        doc.end = midnights.get(i + 1).copied().unwrap_or(end);
        let f = fives_of(&dbs.stats, &newer, &w, &doc, now + 1)?;
        doc.drawn_quarters = f.drawn_quarters;
        doc.peak_quarter = f.peak_quarter;
        out.push(doc);
    }
    Ok(out)
}

/// The days of homes whose rows were written late (`written`, each value's
/// oldest hour written, [`History::take_written`]) into a day that has its
/// document: made again from that day, on the database thread.
fn late(core: &Core, dbs: &crate::db::Dbs, written: &HashMap<i64, i64>) -> Result<(), String> {
    let mut by_home: HashMap<String, (TimeZone, i64)> = HashMap::new();
    {
        let m = lock(&core.model);
        for (v, start) in written {
            let Some(key) = m.value_keys.get(v) else { continue };
            let Some(home) = m.devices.get(&key.0).map(|d| d.home.clone()) else {
                continue;
            };
            let tz = m.tz_of(&home).clone();
            let e = by_home.entry(home).or_insert((tz, *start));
            e.1 = e.1.min(*start);
        }
        // In a building that shares its solar, a late hour of one home
        // changes every home's shares of that day (energy/sharing.rs).
        if m.building.on && !by_home.is_empty() && super::sharing::snap(&dbs.home).is_some() {
            let first = by_home.values().map(|x| x.1).min().unwrap_or(i64::MAX);
            for h in m.building.homes.keys() {
                let tz = m.tz_of(h).clone();
                let e = by_home.entry(h.clone()).or_insert((tz, first));
                e.1 = e.1.min(first);
            }
        }
    }
    for (home, (tz, start)) in by_home {
        let day = tz.local_day(start);
        let has: Option<i64> = dbs
            .stats
            .prepare_cached(&newest_sql())
            .and_then(|mut st| {
                st.query_row(params![day, i64::MAX, &home], |r| r.get(0))
                    .optional()
            })
            .map_err(e)?;
        if has.is_some() {
            redo_from(dbs, &home, day)?;
        }
    }
    Ok(())
}

/// The day rollup after a batch of history is written, at `now`: the days
/// rows were written late into marked to be made again, then every home's
/// days made, a calendar month per database call, each call its own, so
/// that other work goes on between them. Answers the calls made.
pub(crate) async fn roll_at(core: &Arc<Core>, now: i64) -> usize {
    // With no home on, nothing: the rows written late wait for a rollup.
    if !super::switch::any(core) {
        return 0;
    }
    let written = lock(&core.history).take_written();
    let mut calls = 0;
    if !written.is_empty() {
        let c = core.clone();
        if let Err(x) = core.db.call(move |dbs| late(&c, dbs, &written)).await {
            tracing::warn!("energy: rows written late were not looked at: {x}");
        }
    }
    // The homes with energy on: one turned on again makes the days missing
    // since from the rows kept (energy/switch.rs).
    let homes: Vec<String> = {
        let m = lock(&core.model);
        m.homes()
            .iter()
            .filter(|h| m.energy.on(&h.id))
            .map(|h| h.id.clone())
            .collect()
    };
    for home in homes {
        loop {
            let (c, h) = (core.clone(), home.clone());
            calls += 1;
            match core.db.call(move |dbs| step(&c, dbs, &h, now)).await {
                Ok(true) => continue,
                Ok(false) => break,
                Err(x) => {
                    tracing::warn!("energy: the day documents of {home} were not made: {x}");
                    break;
                }
            }
        }
    }
    // The charging sessions followed (energy/sessions.rs).
    super::sessions::roll(core, now).await;
    // A building's shared solar as its parts and flats now allow it.
    if lock(&core.model).building.on {
        super::sharing::tidy(core).await;
    }
    calls
}

/// Whether the rollup runs ([`after_flush`]).
static ROLLING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Starts the rollup beside the periodic writes after one of them, unless
/// it runs already.
pub(crate) fn after_flush(core: &Arc<Core>) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    // With no home on, nothing runs: the rows written late wait in the
    // history for the next rollup (energy/switch.rs).
    if !super::switch::any(core) || ROLLING.swap(true, Relaxed) {
        return false;
    }
    let core = core.clone();
    tokio::spawn(async move {
        roll_at(&core, now_ms()).await;
        ROLLING.store(false, Relaxed);
    });
    true
}

/// [`Fives`] of a home's day from its 5-minute rows, now, with what waits
/// in the history: `GET /energy/profile` of a day whose rows are kept.
pub(super) fn profile_now(
    core: &Core,
    dbs: &crate::db::Dbs,
    home: &str,
    day: i64,
    now: i64,
) -> Result<ProfileDay, String> {
    let s = Setup::home(&lock(&core.model), home);
    let tz = s.tz.clone();
    let (start, end) = (periods::midnight(&tz, day), periods::midnight(&tz, day + 1));
    let to = end.min(now);
    let apart = super::roles_api::phases_apart(&dbs.home, home)?;
    let w = super::work_of(core, &dbs.stats, &s, vec![start], (start, end), (now, apart))?;
    let mut doc = count_day(&w, 0);
    doc.day = day;
    doc.end = end;
    let newer: HashMap<i64, Vec<StatRow>> = {
        let h = lock(&core.history);
        s.rows()
            .into_iter()
            .map(|v| {
                let u = h.unwritten(v, false);
                (v, u.ended.into_iter().chain(u.running).collect())
            })
            .collect()
    };
    Ok(fives_of(&dbs.stats, &newer, &w, &doc, to)?.profile)
}

// ------------------------------------------------------------------ what makes days again

/// The values of a device's parts that count energy (an energy meter's,
/// a charger's energy charged, the time on of a part with an estimate):
/// where its hourly rows begin.
pub(crate) fn energy_values(m: &Model, device: &str) -> Vec<i64> {
    let Some(d) = m.devices.get(device) else {
        return Vec::new();
    };
    m.value_ids
        .iter()
        .filter(|(k, _)| {
            k.0 == device
                && match (k.2.as_str(), k.3.as_str()) {
                    ("energy_meter", "imported" | "exported") | ("ev_charger", "energy") => true,
                    ("onoff", "on") => d.parts.get(&k.1).is_some_and(|o| o.estimate.is_some()),
                    _ => false,
                }
        })
        .map(|(_, v)| *v)
        .collect()
}

/// Whether a device's change makes every day of its home count otherwise:
/// an estimate set, changed or taken away, its energy settings, its kind
/// (a light counts at its brightness, a part's kind decides its phase). A
/// constant estimate counts from the day its device was added, so its days
/// are made again from then (energy/constant.rs, `redo_days`), not here.
pub(crate) fn device_counts_otherwise(before: &DeviceRec, after: &DeviceRec) -> bool {
    let timed = |o: &crate::model::PartOverride| o.estimate.filter(|e| !e.constant);
    let energy = |d: &DeviceRec| {
        let mut v: Vec<_> = d
            .parts
            .iter()
            .filter(|(_, o)| timed(o).is_some() || o.energy.is_some() || o.kind.is_some())
            .map(|(p, o)| (p.clone(), timed(o), o.energy.clone(), o.kind.clone()))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    };
    energy(before) != energy(after) || before.kind != after.kind
}

/// Every home's tariffs in force (its own or the default), to be compared
/// after a change ([`tariffs_changed`]).
pub(crate) fn tariffs_now(m: &Model) -> Vec<(String, Option<Arc<Tariffs>>)> {
    m.homes()
        .iter()
        .map(|h| (h.id.clone(), m.tariffs.of(&h.id).map(|t| t.0)))
        .collect()
}

/// The first local day whose energy is priced otherwise by `after` than by
/// `before`: every day for another currency, else the first day from which
/// the electricity tariffs in force (import or export) differ; none when
/// they price alike.
pub(crate) fn priced_otherwise_from(before: Option<&Tariffs>, after: Option<&Tariffs>) -> Option<i64> {
    let (b, a) = match (before, after) {
        (None, None) => return None,
        (Some(b), Some(a)) if b.currency == a.currency => (b, a),
        _ => return Some(i64::MIN),
    };
    let mut first: Option<i64> = None;
    for medium in [super::tariffs::ELECTRICITY, "electricity_export"] {
        let (lb, la) = (b.of(medium), a.of(medium));
        let mut days: Vec<i64> = lb
            .iter()
            .chain(la)
            .map(|t| t.valid_from.unwrap_or(i64::MIN))
            .collect();
        days.push(i64::MIN);
        days.sort_unstable();
        days.dedup();
        let same = |x: Option<&super::tariffs::Tariff>, y: Option<&super::tariffs::Tariff>| match (x, y) {
            (None, None) => true,
            (Some(x), Some(y)) => {
                x.price == y.price
                    && x.standing == y.standing
                    && x.capacity_fee == y.capacity_fee
                    && x.calorific_value == y.calorific_value
            }
            _ => false,
        };
        if let Some(d) = days
            .into_iter()
            .find(|d| !same(tariff_at(lb, *d), tariff_at(la, *d)))
        {
            first = Some(first.map_or(d, |f| f.min(d)));
        }
    }
    first
}

/// The tariff of `list` in force on a local day.
fn tariff_at(list: &[super::tariffs::Tariff], day: i64) -> Option<&super::tariffs::Tariff> {
    super::tariffs::in_force(list, day).map(|k| &list[k])
}

/// After the tariffs changed (the model holds them): each home whose days
/// are priced otherwise has them made again from the first such day.
pub(crate) async fn tariffs_changed(core: &Core, before: Vec<(String, Option<Arc<Tariffs>>)>) {
    let after = tariffs_now(&lock(&core.model));
    for (home, b) in before {
        let a = after
            .iter()
            .find(|(h, _)| *h == home)
            .and_then(|(_, t)| t.clone());
        if let Some(day) = priced_otherwise_from(b.as_deref(), a.as_deref()) {
            redo(core, &home, day).await;
        }
    }
}

/// Every home's time zone's name, to be compared after a change
/// ([`zones_changed`]).
pub(crate) fn zones(m: &Model) -> Vec<(String, String)> {
    m.homes()
        .iter()
        .map(|h| (h.id.clone(), m.tz_of(&h.id).name.clone()))
        .collect()
}

/// After time zones changed (the model holds them): each home whose zone
/// is another has its documents dropped and every day made again.
pub(crate) async fn zones_changed(core: &Core, before: Vec<(String, String)>) {
    // A home's day and hours (energy/device.rs).
    super::device::touch_all(core);
    let after = zones(&lock(&core.model));
    let changed: Vec<String> = before
        .into_iter()
        .filter(|(h, z)| after.iter().any(|(x, y)| x == h && y != z))
        .map(|(h, _)| h)
        .collect();
    if changed.is_empty() {
        return;
    }
    let r = core
        .db
        .call(move |dbs| {
            for h in &changed {
                time_zone_changed(dbs, h)?;
            }
            Ok(())
        })
        .await;
    if let Err(x) = r {
        tracing::warn!("energy: the day documents of a home whose time zone changed were not dropped: {x}");
    }
}

mod summary;

#[cfg(test)]
mod tests;
