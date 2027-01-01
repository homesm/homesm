//! What history stores of a fast value (architecture.md, "Storage"): a
//! numeric reading of a value with statistics, or of one the catalogue
//! marks `changes: periodic` (a voltage, a current), is always counted in
//! its 5-minute and hourly statistics where it has them, and always passed
//! on live, but stored only when [`THIN_MS`] have passed since the value's
//! last stored reading or it differs from that one by [`THIN_SHARE`] of it,
//! and by no less than the value's smallest step. A reading held back is
//! stored with the next write if no later one was stored, so the stored
//! series ends at the newest reading; an unavailable reading stores it
//! first, at its own time. A P1 meter's power every second is stored about
//! every 10 seconds, a step of a kettle at once.

use super::{History, StatKind};

/// A fast value's reading is stored when this long has passed since its
/// last stored one…
pub const THIN_MS: i64 = 10_000;
/// …or when it differs from that one by this share of it.
pub const THIN_SHARE: f64 = 0.05;

impl History {
    /// A numeric reading of a value with statistics or that changes
    /// periodically, `step` its smallest step (by its decimals; 0 for a value
    /// without them): counted where it has statistics, and stored as
    /// [`History::number`] stores it when it is due, else held back until
    /// the next write ([`History::take`]). A reading older than the last
    /// stored one is stored as it is, the last stored and the held reading
    /// left as they are; a held reading is never replaced by an older one.
    pub fn number_thinned(&mut self, value_id: i64, t: i64, v: f64, stat: Option<StatKind>, step: f64) {
        if let Some(kind) = stat {
            self.accumulate(value_id, t, v, kind);
        }
        let due = match self.last_stored.get(&value_id) {
            Some(&(last_t, _)) if t < last_t => {
                if self.room() {
                    super::push_bounded(&mut self.samples, (value_id, t, Some(v)));
                }
                return;
            }
            Some(&(last_t, Some(last))) => {
                t - last_t >= THIN_MS || (v - last).abs() >= (THIN_SHARE * last.abs()).max(step)
            }
            _ => true,
        };
        let newer_held = self.held.get(&value_id).is_some_and(|&(held_t, _)| held_t > t);
        if due {
            // A later reading of the value: the one held back is not stored.
            if !newer_held {
                self.held.remove(&value_id);
            }
            self.number(value_id, t, Some(v), None);
        } else if !newer_held {
            self.held.insert(value_id, (t, Some(v)));
        }
    }

    /// A numeric value that cannot be had: its reading held back is stored
    /// first, at its own time, then the null, so that the null is the last
    /// stored reading and the device back with that same value is stored.
    pub fn number_unavailable(&mut self, value_id: i64, t: i64) {
        if let Some((at, v)) = self.held.remove(&value_id)
            && self.room()
        {
            self.last_stored.insert(value_id, (at, v));
            super::push_bounded(&mut self.samples, (value_id, at, v));
        }
        self.number(value_id, t, None, None);
    }

    /// Stores the readings held back, each the newest of its value, before
    /// a write.
    pub(super) fn release_held(&mut self) {
        let mut held: Vec<(i64, (i64, Option<f64>))> = self.held.drain().collect();
        held.sort_by_key(|(id, (t, _))| (*t, *id));
        for (value_id, (t, v)) in held {
            if !self.room() {
                continue;
            }
            self.last_stored.insert(value_id, (t, v));
            super::push_bounded(&mut self.samples, (value_id, t, v));
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::super::{FLUSH_EVERY, MAX_PENDING, StatRow, TotalRule};
    use super::*;
    use std::collections::BTreeMap;

    /// 15 January 2026, 06:00 UTC.
    const START: i64 = 1_768_456_800_000;
    const VALUES: i64 = 10;

    /// Value `id`'s reading at second `s` of the hour, with its statistics
    /// and smallest step: four powers (W, whole watts) that wobble by up to
    /// 2 % and step up by 2 kW and down again now and then (a kettle, a heat
    /// pump); two currents (A, a hundredth) and two voltages (V, a tenth),
    /// which change periodically and have no statistics, as the
    /// catalogue's; and two energy totals (Wh) that rise.
    fn reading(id: i64, s: i64) -> (f64, Option<StatKind>, f64) {
        // -20 to 20.
        let wobble = |k: i64| ((s * 7919 + k * 104_729) % 41) as f64 - 20.0;
        match id {
            0..4 => {
                let base = 400.0 + 150.0 * id as f64;
                let on = (s / (300 + 60 * id)) % 2 == 1;
                let w = base * (1.0 + wobble(id) / 1000.0) + if on { 2000.0 } else { 0.0 };
                (w.round(), Some(StatKind::Measurement), 1.0)
            }
            4 | 5 => {
                let a = 2.0 + 0.5 * id as f64 + wobble(id) / 200.0;
                ((a * 100.0).round() / 100.0, None, 0.01)
            }
            6 | 7 => {
                let v = 230.0 + wobble(id) / 20.0;
                ((v * 10.0).round() / 10.0, None, 0.1)
            }
            _ => {
                let total = 12_345_678.0 + (s as f64 * (0.3 + 0.1 * id as f64)).floor();
                (
                    total,
                    Some(StatKind::Total(TotalRule::of(Some("watt_hour"), false, false))),
                    1.0,
                )
            }
        }
    }

    fn rows(rows: &[(bool, StatRow)]) -> Vec<String> {
        let mut out: Vec<String> = rows
            .iter()
            .map(|(hour, r)| {
                format!(
                    "{hour} {} {} {:?} {:?} {:?} {:?} {:?} {:?} {} {:?}",
                    r.value_id, r.start, r.mean, r.min, r.max, r.sum, r.last, r.n, r.flags, r.high
                )
            })
            .collect();
        out.sort();
        out
    }

    /// Ten values at 1 Hz for an hour, through history with its thinning and
    /// a write every [`FLUSH_EVERY`]: what is pending between writes stays far below
    /// [`MAX_PENDING`], each value has at most one stored reading in 10
    /// seconds unless it moved by 5 % or is the newest at a write, the
    /// stored series ends at the newest reading, and the statistics are the
    /// same as those of every reading stored.
    #[test]
    fn ten_fast_values_for_an_hour_are_thinned_and_counted_the_same() {
        let mut thin = History::default();
        let mut every = History::default();
        let mut stored: BTreeMap<i64, Vec<(i64, f64, bool)>> = BTreeMap::new();
        let (mut stats_thin, mut stats_every) = (Vec::new(), Vec::new());
        let mut most = 0;
        let mut newest: BTreeMap<i64, (i64, f64)> = BTreeMap::new();
        type Kept = BTreeMap<i64, Vec<(i64, f64, bool)>>;
        fn write(h: &mut History, all: bool, now: i64, kept: Option<&mut Kept>) -> super::super::Pending {
            let p = h.take(all, now);
            if let Some(kept) = kept {
                for (id, t, v) in &p.samples {
                    kept.entry(*id).or_default().push((*t, v.unwrap(), false));
                }
            }
            p
        }
        for s in 0..3600 {
            let t = START + s * 1000;
            for id in 0..VALUES {
                let (v, kind, step) = reading(id, s);
                thin.number_thinned(id, t, v, kind, step);
                every.number(id, t, Some(v), kind);
                newest.insert(id, (t, v));
            }
            most = most.max(thin.samples.len() + thin.states.len() + thin.activity.len());
            if (s + 1) % (FLUSH_EVERY / 1000) == 0 {
                // The write: the readings held back go with it, each
                // the newest of its value.
                let p = write(&mut thin, false, t, Some(&mut stored));
                // The stored series ends at the newest reading: at its
                // moment, or at an earlier one of the same value that
                // History::number stored and did not store again.
                for (id, (nt, nv)) in &newest {
                    let last = stored.get_mut(id).and_then(|l| l.last_mut()).unwrap();
                    assert!(
                        last.1 == *nv && last.0 <= *nt,
                        "value {id} at second {s}: {last:?}"
                    );
                    last.2 = last.0 == *nt;
                }
                stats_thin.extend(p.stats);
                stats_every.extend(write(&mut every, false, t, None).stats);
            }
        }
        let end = START + 3600 * 1000;
        stats_thin.extend(write(&mut thin, true, end, Some(&mut stored)).stats);
        stats_every.extend(write(&mut every, true, end, None).stats);

        assert!(most < MAX_PENDING / 50, "{most} pending at most");
        for (id, list) in &stored {
            let (_, _, step) = reading(*id, 0);
            for w in list.windows(2) {
                let ((t0, v0, _), (t1, v1, at_write)) = (w[0], w[1]);
                assert!(t1 > t0, "value {id}");
                if t1 - t0 < THIN_MS {
                    assert!(
                        at_write || (v1 - v0).abs() >= (THIN_SHARE * v0.abs()).max(step),
                        "value {id}: {v0} at {t0} then {v1} at {t1}"
                    );
                }
            }
            // About one in 10 s, a few more for the steps and the writes: a
            // tenth of the 3,600 readings.
            assert!(list.len() <= 480, "value {id}: {} stored", list.len());
            assert!(list.len() >= 250, "value {id}: {} stored", list.len());
        }
        // The hourly and 5-minute statistics are those of every reading.
        assert!(!stats_every.is_empty());
        assert_eq!(rows(&stats_thin), rows(&stats_every));
        assert!(rows(&stats_thin).iter().any(|r| r.starts_with("true ")));
    }

    /// Through the core: a P1 meter's voltage, a value of the catalogue that
    /// changes periodically and has no statistics, at 1 Hz for a minute, is
    /// stored about one reading in 10; a value that moves by more than 5 %
    /// each second (a tariff's number) is stored each time.
    #[tokio::test]
    async fn a_p1_meter_s_voltage_through_the_core_is_stored_about_every_10_s() {
        use homesm_base::{Data, Quality};
        use homesm_protocol::{Availability, Device, Identifier, Part, PartCapability, Reading};
        let h = crate::api::tests::home().await;
        let c = &h.core;
        c.module_devices(
            "zigbee",
            vec![
                Device::new(
                    "p1_a",
                    vec![Identifier::new("serial", "K8EG004046395507")],
                    Availability::Online,
                    vec![
                        Part::new(
                            "l1",
                            vec![PartCapability::new("power_measurement").with_values(&["voltage"])],
                        ),
                        Part::new(
                            "grid",
                            vec![PartCapability::new("reading").with_values(&["number"])],
                        ),
                    ],
                )
                .kind("power_meter"),
            ],
            true,
        );
        let id = crate::core::lock(&c.model)
            .device_id_for("zigbee", "p1_a")
            .cloned()
            .unwrap();
        let start = homesm_base::time::now_ms() - 120_000;
        for s in 0..60 {
            let at = start + s * 1000;
            c.module_readings(
                "zigbee",
                vec![
                    Reading::new(
                        "p1_a",
                        "l1",
                        "power_measurement",
                        "voltage",
                        Data::Number(230.0 + (s % 3) as f64 / 10.0),
                    )
                    .at(at)
                    .quality(Quality::Fresh),
                    Reading::new("p1_a", "grid", "reading", "number", Data::Number((s % 2) as f64))
                        .at(at)
                        .quality(Quality::Fresh),
                ],
            );
        }
        let stored = |part: &str, cap: &str, value: &str| {
            let m = crate::core::lock(&c.model);
            let key = (id.clone(), part.to_owned(), cap.to_owned(), value.to_owned());
            let vid = *m.value_ids.get(&key).unwrap();
            drop(m);
            crate::core::lock(&c.history)
                .pending_numbers(vid, start, start + 60_000)
                .len()
        };
        let voltage = stored("l1", "power_measurement", "voltage");
        assert!((6..=8).contains(&voltage), "{voltage}");
        assert_eq!(stored("grid", "reading", "number"), 60);
    }

    /// An unavailable reading stores the value's held reading first, at its
    /// own time, then the null: the device back with that value is stored,
    /// and the series is the value, unavailable, the value again.
    #[test]
    fn an_unavailable_reading_stores_the_held_one_first() {
        let m = StatKind::Measurement;
        let mut h = History::default();
        h.number_thinned(1, 0, 100.0, Some(m), 1.0);
        h.number_thinned(1, 1000, 101.0, Some(m), 1.0);
        h.number_unavailable(1, 2000);
        let mut series = h.take(false, 3000).samples;
        h.number_thinned(1, 12_000, 101.0, Some(m), 1.0);
        series.extend(h.take(false, 13_000).samples);
        series.sort_by_key(|x| x.1);
        assert_eq!(
            series,
            [
                (1, 0, Some(100.0)),
                (1, 1000, Some(101.0)),
                (1, 2000, None),
                (1, 12_000, Some(101.0))
            ]
        );
    }

    /// A reading older than the value's last stored one (a late one) is
    /// stored as it is and counted, the last stored and the held reading
    /// left as they are; a held reading is never replaced by an older one,
    /// whether that one is due or not.
    #[test]
    fn an_older_reading_is_stored_as_it_is_and_the_newer_held_one_stays() {
        let m = StatKind::Measurement;
        let mut h = History::default();
        h.number_thinned(1, 10_000, 100.0, Some(m), 1.0);
        h.number_thinned(1, 15_000, 101.0, Some(m), 1.0);
        h.number_thinned(1, 9_000, 300.0, Some(m), 1.0);
        assert_eq!(h.last_stored.get(&1), Some(&(10_000, Some(100.0))));
        assert_eq!(h.held.get(&1), Some(&(15_000, Some(101.0))));
        // Between the last stored and the held one: a reading not due is
        // dropped, one due is stored; the held one stays either way.
        h.number_thinned(1, 12_000, 102.0, Some(m), 1.0);
        h.number_thinned(1, 13_000, 200.0, Some(m), 1.0);
        assert_eq!(h.held.get(&1), Some(&(15_000, Some(101.0))));
        let mut series = h.take(false, 16_000).samples;
        series.sort_by_key(|x| x.1);
        assert_eq!(
            series,
            [
                (1, 9_000, Some(300.0)),
                (1, 10_000, Some(100.0)),
                (1, 13_000, Some(200.0)),
                (1, 15_000, Some(101.0))
            ]
        );
        assert_eq!(h.last_stored.get(&1), Some(&(15_000, Some(101.0))));
        // The late reading is counted in the statistics too.
        let stats = h.take(true, 16_000).stats;
        let five = stats.iter().find(|(hour, r)| !hour && r.value_id == 1).unwrap();
        assert_eq!(five.1.max, Some(300.0));
    }

    /// A value without statistics that changes periodically (a voltage) is
    /// thinned too: a reading a second is stored about every 10 s.
    #[test]
    fn a_periodic_value_without_statistics_is_thinned() {
        let mut h = History::default();
        for s in 0..60 {
            h.number_thinned(3, s * 1000, 230.0 + (s % 3) as f64 / 10.0, None, 0.1);
        }
        let stored = h.take(false, 60_000).samples;
        assert!((6..=8).contains(&stored.len()), "{stored:?}");
        assert_eq!(stored.last().map(|x| x.1), Some(59_000));
    }

    /// A reading held back is dropped once a later one is stored; one held
    /// back at a write is stored then; a step of 5 % or more is stored at
    /// once; a value at 0 stores any step of its decimals.
    #[test]
    fn a_reading_held_back_is_stored_with_the_next_write_unless_a_later_one_was() {
        let m = StatKind::Measurement;
        let mut h = History::default();
        h.number_thinned(1, 0, 100.0, Some(m), 1.0);
        h.number_thinned(1, 1000, 102.0, Some(m), 1.0);
        h.number_thinned(1, 2000, 106.0, Some(m), 1.0);
        h.number_thinned(1, 3000, 107.0, Some(m), 1.0);
        assert_eq!(h.samples, [(1, 0, Some(100.0)), (1, 2000, Some(106.0))]);
        // 10 s after the last stored: stored, the one held back dropped.
        h.number_thinned(1, 12_000, 108.0, Some(m), 1.0);
        h.number_thinned(1, 13_000, 109.0, Some(m), 1.0);
        let p = h.take(false, 14_000);
        assert_eq!(
            p.samples,
            [
                (1, 0, Some(100.0)),
                (1, 2000, Some(106.0)),
                (1, 12_000, Some(108.0)),
                (1, 13_000, Some(109.0))
            ]
        );
        assert!(h.take(false, 15_000).samples.is_empty());
        // A value at 0: a step of its decimals is stored, none less.
        h.number_thinned(2, 20_000, 0.0, Some(m), 0.1);
        h.number_thinned(2, 21_000, 0.04, Some(m), 0.1);
        h.number_thinned(2, 22_000, 0.1, Some(m), 0.1);
        assert_eq!(h.samples, [(2, 20_000, Some(0.0)), (2, 22_000, Some(0.1))]);
        // A reading equal to the last stored, 10 s on, is not stored again
        // (History::number's own rule), and the one held back before it
        // is not either: the series ends at the newest reading's value.
        h.number_thinned(2, 23_000, 0.102, Some(m), 0.1);
        h.number_thinned(2, 33_000, 0.1, Some(m), 0.1);
        assert_eq!(h.take(false, 34_000).samples.len(), 2);
    }
}
