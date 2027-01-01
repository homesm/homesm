//! A closed day's summary (`energy_sum`, beside its document in
//! `energy_day`): exactly what a period reads of the day, written by the
//! rollup with the document ([`super::step`]) from the document as it reads
//! back, so a period summed from summaries is the one summed from the
//! documents to the last bit. Long periods read summaries alone
//! ([`super::from_documents`]); what needs the whole document (a day made
//! again, a day cut at a moment for the capacity fee) reads it.
//!
//! Its columns name the capacity fee's figures of the day, so the fee reads
//! them with no blob ([`crate::energy::capacity`]); its blob, `sum`, holds
//! the rest in a layout of its own, little-endian, every figure a whole
//! `f64` (never rounded again): its format ([`super::DAY_FORMAT`]); the
//! day's midnight; whether a part was replaced in it; the hours priced at a
//! fallback and with no price (masks); the home's figures summed over the
//! day (used, drawn, returned, meter, cost, credit, produced, charged,
//! discharged, netted); the low-carbon sums (kind, source, covered, low,
//! missing); each part's figures (measured, estimated, out, cost, the hours
//! and quarter-hour masks, the flags), keyed by its value id; the balance's
//! figures, each part's at what the home paid keyed by its value id, and
//! what its losses took; the shared solar's sums. A part with no value id
//! (a constant estimate) is keyed by its device and part instead; no other
//! name, role or hour is kept. A blob that cannot be read is no summary:
//! its day is worked out from the hourly rows.

use super::{DAY_FORMAT, DayDoc, HomeFig, PartFig};
use crate::energy::balance::{DayBalance, Mix, Paid, Removed, Split, Step};
use crate::energy::capacity::DayPeaks;
use crate::energy::sharing;

// ------------------------------------------------------------------ writing

/// A summary being written.
struct Out(Vec<u8>);

impl Out {
    fn u8(&mut self, x: u8) {
        self.0.push(x);
    }

    fn u32(&mut self, x: u32) {
        self.0.extend_from_slice(&x.to_le_bytes());
    }

    fn len(&mut self, n: usize) {
        self.u32(u32::try_from(n).unwrap_or(u32::MAX));
    }

    fn i64(&mut self, x: i64) {
        self.0.extend_from_slice(&x.to_le_bytes());
    }

    fn f64(&mut self, x: f64) {
        self.0.extend_from_slice(&x.to_le_bytes());
    }

    fn opt(&mut self, x: Option<f64>) {
        match x {
            Some(x) => {
                self.u8(1);
                self.f64(x);
            }
            None => self.u8(0),
        }
    }

    fn str(&mut self, s: &str) {
        self.len(s.len());
        self.0.extend_from_slice(s.as_bytes());
    }

    /// A part's key: its value id, or with none, its device and part.
    fn key(&mut self, value: i64, device: &str, part: &str) {
        self.i64(value);
        if value == 0 {
            self.str(device);
            self.str(part);
        }
    }

    fn mix(&mut self, m: &Mix) {
        for x in [m.sun_wh, m.grid_wh, m.unknown_wh, m.cost, m.co2_g] {
            self.f64(x);
        }
    }

    fn home(&mut self, h: &HomeFig) {
        for x in [
            h.used,
            h.drawn,
            h.returned,
            h.meter,
            h.cost,
            h.credit,
            h.produced,
            h.charged,
            h.discharged,
        ] {
            self.f64(x);
        }
        self.u8(u8::from(h.netted));
    }
}

/// The summary of a day's document `doc` (as it reads back from its
/// stored text).
pub(super) fn write(doc: &DayDoc) -> Vec<u8> {
    let mut o = Out(Vec::with_capacity(256 + 64 * doc.parts.len()));
    o.u32(DAY_FORMAT);
    o.i64(doc.start);
    let replaced = doc
        .parts
        .iter()
        .any(|p| p.flags.iter().any(|(w, _)| w == "replaced"));
    o.u8(u8::from(replaced));
    o.u32(doc.fallback_hours);
    o.u32(doc.unpriced_hours);
    o.home(&HomeFig::of(&doc.home_hours));
    o.len(doc.low_carbon.len());
    for l in &doc.low_carbon {
        o.str(&l.kind);
        o.str(&l.source);
        o.f64(l.covered_wh);
        o.f64(l.low_wh);
        o.u32(l.missing);
    }
    o.len(doc.parts.len());
    for p in &doc.parts {
        o.key(p.value, &p.device, &p.part);
        o.f64(p.measured_wh);
        o.f64(p.estimated_wh);
        o.f64(p.exported_wh);
        o.f64(p.cost.unwrap_or(0.0));
        o.u32(p.hours);
        o.u32(p.quarter_hours);
        o.len(p.flags.len());
        for (w, m) in &p.flags {
            o.str(w);
            o.u32(*m);
        }
    }
    match &doc.balance {
        Some(b) => {
            o.u8(1);
            balance(&mut o, b, doc);
        }
        None => o.u8(0),
    }
    shared_out(&mut o, doc.shared.as_ref());
    o.0
}

/// The shared solar's sums, none as a 0.
fn shared_out(o: &mut Out, s: Option<&sharing::Sums>) {
    match s {
        Some(s) => {
            o.u8(1);
            o.len(s.kinds.len());
            for k in &s.kinds {
                o.str(k);
            }
            for x in [s.solar_wh, s.to_common, s.to_grid, s.common_wh] {
                o.f64(x);
            }
            o.len(s.flats.len());
            for (home, f) in &s.flats {
                o.str(home);
                for x in f {
                    o.f64(*x);
                }
            }
        }
        None => o.u8(0),
    }
}

/// A day's balance: its figures, each part's by its value id (its part's
/// of the document, a name's first).
fn balance(o: &mut Out, b: &DayBalance, doc: &DayDoc) {
    balance_figures(o, b);
    o.len(b.parts.len());
    for x in &b.parts {
        let value = doc
            .parts
            .iter()
            .find(|p| p.device == x.device && p.part == x.part)
            .map_or(0, |p| p.value);
        o.key(value, &x.device, &x.part);
        for y in [x.wh, x.sun_wh, x.cost, x.grid_cost, x.co2_g] {
            o.f64(y);
        }
    }
}

/// A balance's figures, its parts aside: a day's and a month's alike.
fn balance_figures(o: &mut Out, b: &DayBalance) {
    o.i64(b.start);
    let s = &b.streams;
    for x in [
        s.drawn,
        s.returned,
        s.produced,
        s.charged,
        s.discharged,
        s.from_car,
    ] {
        o.f64(x);
    }
    let p = &b.split;
    for x in [
        p.grid_home,
        p.grid_battery,
        p.sun_home,
        p.sun_battery,
        p.sun_grid,
        p.battery_home,
        p.battery_grid,
        p.car_home,
        p.home,
        p.disagree,
        p.unplaced_returned,
        p.unplaced_charged,
    ] {
        o.f64(x);
    }
    for x in [
        b.battery_home_sun,
        b.battery_grid_sun,
        b.battery_unknown,
        b.saved,
        b.co2_g,
    ] {
        o.f64(x);
    }
    o.u32(b.hours_missing);
    for x in [b.sun_in, b.paid, b.at_grid, b.co2_in] {
        o.f64(x);
    }
    o.mix(&b.mix_start);
    o.mix(&b.mix_end);
    o.opt(b.spans_wh);
    o.u8(u8::from(b.approximate));
    o.opt(b.stored_change);
    o.len(b.removed.len());
    for r in &b.removed {
        o.i64(r.at);
        o.f64(r.wh);
        o.f64(r.cost);
        o.f64(r.co2_g);
    }
}

// ------------------------------------------------------------------ reading

/// A summary being read: every read answers none past its end.
pub(super) struct In<'a>(&'a [u8]);

impl<'a> In<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(head)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    fn bool(&mut self) -> Option<bool> {
        Some(self.u8()? != 0)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn len(&mut self) -> Option<usize> {
        usize::try_from(self.u32()?).ok()
    }

    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn f64(&mut self) -> Option<f64> {
        Some(f64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn opt(&mut self) -> Option<Option<f64>> {
        Some(match self.u8()? {
            0 => None,
            _ => Some(self.f64()?),
        })
    }

    fn str(&mut self) -> Option<&'a str> {
        let n = self.len()?;
        std::str::from_utf8(self.take(n)?).ok()
    }

    /// A part's key: its value id, and with none, its device and part.
    fn key(&mut self) -> Option<Key<'a>> {
        let value = self.i64()?;
        let names = match value {
            0 => Some((self.str()?, self.str()?)),
            _ => None,
        };
        Some(Key { value, names })
    }

    fn mix(&mut self) -> Option<Mix> {
        Some(Mix {
            sun_wh: self.f64()?,
            grid_wh: self.f64()?,
            unknown_wh: self.f64()?,
            cost: self.f64()?,
            co2_g: self.f64()?,
        })
    }

    fn home(&mut self) -> Option<HomeFig> {
        Some(HomeFig {
            used: self.f64()?,
            drawn: self.f64()?,
            returned: self.f64()?,
            meter: self.f64()?,
            cost: self.f64()?,
            credit: self.f64()?,
            produced: self.f64()?,
            charged: self.f64()?,
            discharged: self.f64()?,
            netted: self.bool()?,
        })
    }

    fn shared(&mut self) -> Option<Option<sharing::Sums>> {
        if !self.bool()? {
            return Some(None);
        }
        let mut s = sharing::Sums::default();
        for _ in 0..self.len()? {
            s.kinds.push(self.str()?.to_owned());
        }
        s.solar_wh = self.f64()?;
        s.to_common = self.f64()?;
        s.to_grid = self.f64()?;
        s.common_wh = self.f64()?;
        for _ in 0..self.len()? {
            let home = self.str()?.to_owned();
            s.flats
                .insert(home, [self.f64()?, self.f64()?, self.f64()?, self.f64()?]);
        }
        Some(Some(s))
    }
}

/// A part's key in a summary.
#[derive(Debug, Clone, Copy)]
pub(super) struct Key<'a> {
    pub value: i64,
    pub names: Option<(&'a str, &'a str)>,
}

/// One part's figures of a summary, its flags in a list beside it.
pub(super) struct PartIn<'a> {
    pub key: Key<'a>,
    pub fig: PartFig,
    pub flags: Vec<(&'a str, u32)>,
}

/// A low-carbon sum read: its kind, its source, the energy covered, of it
/// low-carbon, and the hours missing.
pub(super) type LowIn<'a> = (&'a str, &'a str, f64, f64, u32);

/// A balance part read: its key and its figures at what the home paid
/// ([`paid_figures`]).
pub(super) type PaidIn<'a> = (Key<'a>, [f64; 5]);

/// A summary read: what [`super::Sum`] keeps of a day, the parts still by
/// their keys.
pub(super) struct Read<'a> {
    pub start: i64,
    pub replaced: bool,
    pub fallback: u32,
    pub unpriced: u32,
    pub home: HomeFig,
    pub low: Vec<LowIn<'a>>,
    pub parts: Vec<PartIn<'a>>,
    /// The balance, its parts taken out, and its parts by their keys.
    pub balance: Option<(DayBalance, Vec<PaidIn<'a>>)>,
    pub shared: Option<sharing::Sums>,
}

/// A summary's day, the format checked; none for a blob that cannot be
/// read.
pub(super) fn read(b: &[u8]) -> Option<Read<'_>> {
    let mut i = In(b);
    if i.u32()? != DAY_FORMAT {
        return None;
    }
    let start = i.i64()?;
    let replaced = i.bool()?;
    let (fallback, unpriced) = (i.u32()?, i.u32()?);
    let home = i.home()?;
    let mut low = Vec::new();
    for _ in 0..i.len()? {
        low.push((i.str()?, i.str()?, i.f64()?, i.f64()?, i.u32()?));
    }
    let mut parts = Vec::new();
    for _ in 0..i.len()? {
        let key = i.key()?;
        let fig = PartFig {
            measured: i.f64()?,
            estimated: i.f64()?,
            out: i.f64()?,
            cost: i.f64()?,
            hours: i.u32()?,
            quarters: i.u32()?,
        };
        let mut flags = Vec::new();
        for _ in 0..i.len()? {
            flags.push((i.str()?, i.u32()?));
        }
        parts.push(PartIn { key, fig, flags });
    }
    let balance = match i.bool()? {
        true => Some(balance_in(&mut i)?),
        false => None,
    };
    let shared = i.shared()?;
    Some(Read {
        start,
        replaced,
        fallback,
        unpriced,
        home,
        low,
        parts,
        balance,
        shared,
    })
}

fn balance_in<'a>(i: &mut In<'a>) -> Option<(DayBalance, Vec<PaidIn<'a>>)> {
    let b = balance_figures_in(i)?;
    let mut parts = Vec::new();
    for _ in 0..i.len()? {
        let key = i.key()?;
        parts.push((key, [i.f64()?, i.f64()?, i.f64()?, i.f64()?, i.f64()?]));
    }
    Some((b, parts))
}

/// A balance's figures, its parts aside ([`balance_figures`]).
fn balance_figures_in(i: &mut In<'_>) -> Option<DayBalance> {
    let mut b = DayBalance {
        start: i.i64()?,
        streams: Step {
            drawn: i.f64()?,
            returned: i.f64()?,
            produced: i.f64()?,
            charged: i.f64()?,
            discharged: i.f64()?,
            from_car: i.f64()?,
        },
        split: Split {
            grid_home: i.f64()?,
            grid_battery: i.f64()?,
            sun_home: i.f64()?,
            sun_battery: i.f64()?,
            sun_grid: i.f64()?,
            battery_home: i.f64()?,
            battery_grid: i.f64()?,
            car_home: i.f64()?,
            home: i.f64()?,
            disagree: i.f64()?,
            unplaced_returned: i.f64()?,
            unplaced_charged: i.f64()?,
        },
        battery_home_sun: i.f64()?,
        battery_grid_sun: i.f64()?,
        battery_unknown: i.f64()?,
        saved: i.f64()?,
        co2_g: i.f64()?,
        hours_missing: i.u32()?,
        sun_in: i.f64()?,
        paid: i.f64()?,
        at_grid: i.f64()?,
        co2_in: i.f64()?,
        mix_start: i.mix()?,
        mix_end: i.mix()?,
        spans_wh: i.opt()?,
        approximate: i.bool()?,
        stored_change: i.opt()?,
        ..DayBalance::default()
    };
    for _ in 0..i.len()? {
        b.removed.push(Removed {
            at: i.i64()?,
            wh: i.f64()?,
            cost: i.f64()?,
            co2_g: i.f64()?,
        });
    }
    Some(b)
}

/// The mix a summary's balance ended with: what the next day's starts
/// from.
pub(super) fn mix_end(b: &[u8]) -> Option<Mix> {
    read(b)?.balance.map(|(b, _)| b.mix_end)
}

/// A day's capacity figures, as the columns of `energy_sum` keep them
/// (each start and Wh, none as NULL).
pub(super) fn peak_columns(doc: &DayDoc) -> [Option<(i64, f64)>; 3] {
    let p = DayPeaks::of(doc);
    [p.hour, p.quarter, p.peak_quarter]
}

/// A balance part's figures as a summary keeps them ([`Paid`]).
pub(super) fn paid_figures(x: &[f64; 5]) -> Paid {
    Paid {
        wh: x[0],
        sun_wh: x[1],
        cost: x[2],
        grid_cost: x[3],
        co2_g: x[4],
    }
}

// ------------------------------------------------------------------ a month

/// A part's key while a month is summed, its names owned.
#[derive(Debug, Clone, PartialEq)]
struct Owned {
    value: i64,
    names: Option<(String, String)>,
}

impl Owned {
    fn of(k: Key<'_>) -> Owned {
        Owned {
            value: k.value,
            names: k.names.map(|(d, p)| (d.to_owned(), p.to_owned())),
        }
    }

    fn is(&self, k: &Key<'_>) -> bool {
        self.value == k.value
            && match (&self.names, k.names) {
                (Some((d, p)), Some((e, q))) => d == e && p == q,
                (None, None) => true,
                _ => false,
            }
    }
}

/// Whether two keys are one part's.
fn same(a: &Key<'_>, b: &Key<'_>) -> bool {
    a.value == b.value && a.names == b.names
}

/// One part's figures over a month: measured, estimated, out and cost
/// summed day by day; each day's masks (the day's place in the month, its
/// hours and quarter hours) where it has any, and each day's flags.
struct MonthPart {
    key: Owned,
    fig: [f64; 4],
    masks: Vec<(u8, u32, u32)>,
    flags: Vec<(String, u8, u32)>,
}

/// The summary of a month (`energy_month`) from the summaries of each of
/// its days, oldest first: what [`super::Sum`] adds of those days, summed
/// day by day, keyed as a day's summary is; none when a day's cannot be
/// read or a part was replaced in one (such a day is answered from its
/// rows, and its month from its days).
///
/// Its layout, after the format and the month's first midnight: its days;
/// each day's fallback and unpriced masks; the home's figures; the
/// low-carbon sums by kind and source (in the order each was last met);
/// each part's figures with its days' masks and flags; the balance summed as
/// an answer sums days (with what each day moved), each part's at what the
/// home paid with the day it was first met; the shared solar's sums.
pub(super) fn write_month(days: &[&[u8]]) -> Option<Vec<u8>> {
    let mut start = None;
    let (mut fallback, mut unpriced) = (Vec::new(), Vec::new());
    let mut home = HomeFig::default();
    let mut low: Vec<(String, String, f64, f64, u32)> = Vec::new();
    let mut parts: Vec<MonthPart> = Vec::new();
    let mut balance: Option<DayBalance> = None;
    let mut paid: Vec<(Owned, [f64; 5], u8)> = Vec::new();
    let mut shared: Option<sharing::Sums> = None;
    for (o, blob) in days.iter().enumerate() {
        let r = read(blob)?;
        if r.replaced {
            return None;
        }
        let o = u8::try_from(o).ok()?;
        start.get_or_insert(r.start);
        fallback.push(r.fallback);
        unpriced.push(r.unpriced);
        let h = &r.home;
        for (a, b) in [
            (&mut home.used, h.used),
            (&mut home.drawn, h.drawn),
            (&mut home.returned, h.returned),
            (&mut home.meter, h.meter),
            (&mut home.cost, h.cost),
            (&mut home.credit, h.credit),
            (&mut home.produced, h.produced),
            (&mut home.charged, h.charged),
            (&mut home.discharged, h.discharged),
        ] {
            *a += b;
        }
        home.netted |= h.netted;
        for (kind, source, covered, l, missing) in r.low {
            let mut x = match low.iter().position(|x| x.0 == kind && x.1 == source) {
                Some(k) => low.remove(k),
                None => (kind.to_owned(), source.to_owned(), 0.0, 0.0, 0),
            };
            x.2 += covered;
            x.3 += l;
            x.4 += missing;
            low.push(x);
        }
        // A key given twice in a day: its later part, as a day's places.
        let mut met: Vec<Key<'_>> = Vec::new();
        for p in r.parts.iter().rev() {
            if met.iter().any(|k| same(k, &p.key)) {
                continue;
            }
            met.push(p.key);
            let k = match parts.iter().position(|x| x.key.is(&p.key)) {
                Some(k) => k,
                None => {
                    parts.push(MonthPart {
                        key: Owned::of(p.key),
                        fig: [0.0; 4],
                        masks: Vec::new(),
                        flags: Vec::new(),
                    });
                    parts.len() - 1
                }
            };
            let x = &mut parts[k];
            for (a, b) in x
                .fig
                .iter_mut()
                .zip([p.fig.measured, p.fig.estimated, p.fig.out, p.fig.cost])
            {
                *a += b;
            }
            if p.fig.hours != 0 || p.fig.quarters != 0 {
                x.masks.push((o, p.fig.hours, p.fig.quarters));
            }
            for (w, m) in &p.flags {
                x.flags.push(((*w).to_owned(), o, *m));
            }
        }
        if let Some((b, list)) = r.balance {
            balance.get_or_insert_with(|| DayBalance::sum_from(&b)).add(&b);
            // A key given twice in a day: its first, as a day's places.
            let mut met: Vec<Key<'_>> = Vec::new();
            for (key, x) in list {
                if met.iter().any(|k| same(k, &key)) {
                    continue;
                }
                met.push(key);
                match paid.iter_mut().find(|p| p.0.is(&key)) {
                    Some(p) => {
                        for (a, b) in p.1.iter_mut().zip(x) {
                            *a += b;
                        }
                    }
                    None => paid.push((Owned::of(key), x, o)),
                }
            }
        }
        if let Some(x) = r.shared {
            shared.get_or_insert_default().add(&x);
        }
    }
    let mut out = Out(Vec::with_capacity(512 + 96 * parts.len()));
    let o = &mut out;
    o.u32(DAY_FORMAT);
    o.i64(start?);
    o.len(fallback.len());
    for m in fallback.iter().chain(&unpriced) {
        o.u32(*m);
    }
    o.home(&home);
    o.len(low.len());
    for (kind, source, covered, l, missing) in &low {
        o.str(kind);
        o.str(source);
        o.f64(*covered);
        o.f64(*l);
        o.u32(*missing);
    }
    let key = |o: &mut Out, k: &Owned| match &k.names {
        Some((d, p)) => o.key(0, d, p),
        None => o.key(k.value, "", ""),
    };
    o.len(parts.len());
    for p in &parts {
        key(o, &p.key);
        for x in p.fig {
            o.f64(x);
        }
        o.len(p.masks.len());
        for (d, h, q) in &p.masks {
            o.u8(*d);
            o.u32(*h);
            o.u32(*q);
        }
        o.len(p.flags.len());
        for (w, d, m) in &p.flags {
            o.str(w);
            o.u8(*d);
            o.u32(*m);
        }
    }
    match &balance {
        Some(b) => {
            o.u8(1);
            balance_figures(o, b);
            o.len(b.moved.len());
            for (t, x) in &b.moved {
                o.i64(*t);
                o.f64(*x);
            }
            o.len(paid.len());
            for (k, x, first) in &paid {
                key(o, k);
                for y in x {
                    o.f64(*y);
                }
                o.u8(*first);
            }
        }
        None => o.u8(0),
    }
    shared_out(o, shared.as_ref());
    Some(out.0)
}

/// One part's figures of a month read: its figures summed (no masks), each
/// day's masks (the day's place in the month, hours, quarter hours) and
/// flags (word, the day's place, mask).
pub(super) struct MonthPartIn<'a> {
    pub key: Key<'a>,
    pub fig: PartFig,
    pub masks: Vec<(u8, u32, u32)>,
    pub flags: Vec<(&'a str, u8, u32)>,
}

/// A month's balance part read: its key, its figures at what the home paid
/// ([`paid_figures`]), and the month's day it was first met.
pub(super) type MonthPaidIn<'a> = (Key<'a>, [f64; 5], u8);

/// A month's summary read ([`write_month`]).
pub(super) struct MonthRead<'a> {
    pub start: i64,
    /// Each day's fallback and unpriced masks: as many as its days.
    pub fallback: Vec<u32>,
    pub unpriced: Vec<u32>,
    pub home: HomeFig,
    pub low: Vec<LowIn<'a>>,
    pub parts: Vec<MonthPartIn<'a>>,
    /// The balance summed (`moved` each day's), its parts by their keys
    /// with the day each was first met.
    pub balance: Option<(DayBalance, Vec<MonthPaidIn<'a>>)>,
    pub shared: Option<sharing::Sums>,
}

/// A month's summary, the format checked; none for a blob that cannot be
/// read.
pub(super) fn read_month(b: &[u8]) -> Option<MonthRead<'_>> {
    let mut i = In(b);
    if i.u32()? != DAY_FORMAT {
        return None;
    }
    let start = i.i64()?;
    let n = i.len()?;
    let mut fallback = Vec::with_capacity(n.min(31));
    for _ in 0..n {
        fallback.push(i.u32()?);
    }
    let mut unpriced = Vec::with_capacity(n.min(31));
    for _ in 0..n {
        unpriced.push(i.u32()?);
    }
    let home = i.home()?;
    let mut low = Vec::new();
    for _ in 0..i.len()? {
        low.push((i.str()?, i.str()?, i.f64()?, i.f64()?, i.u32()?));
    }
    let mut parts = Vec::new();
    for _ in 0..i.len()? {
        let key = i.key()?;
        let fig = PartFig {
            measured: i.f64()?,
            estimated: i.f64()?,
            out: i.f64()?,
            cost: i.f64()?,
            hours: 0,
            quarters: 0,
        };
        let mut masks = Vec::new();
        for _ in 0..i.len()? {
            masks.push((i.u8()?, i.u32()?, i.u32()?));
        }
        let mut flags = Vec::new();
        for _ in 0..i.len()? {
            flags.push((i.str()?, i.u8()?, i.u32()?));
        }
        parts.push(MonthPartIn {
            key,
            fig,
            masks,
            flags,
        });
    }
    let balance = match i.bool()? {
        true => {
            let mut b = balance_figures_in(&mut i)?;
            for _ in 0..i.len()? {
                b.moved.push((i.i64()?, i.f64()?));
            }
            let mut paid = Vec::new();
            for _ in 0..i.len()? {
                let key = i.key()?;
                let x = [i.f64()?, i.f64()?, i.f64()?, i.f64()?, i.f64()?];
                paid.push((key, x, i.u8()?));
            }
            Some((b, paid))
        }
        false => None,
    };
    let shared = i.shared()?;
    Some(MonthRead {
        start,
        fallback,
        unpriced,
        home,
        low,
        parts,
        balance,
        shared,
    })
}
