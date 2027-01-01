//! The periods' arithmetic: billing cycles through February, the period
//! before and a year before of every kind, the cut across the clocks'
//! changes and against shorter and longer months, a period's months and
//! the spans read for two periods.

use homesm_base::time::{HOUR, format_rfc3339, parse_rfc3339};

use super::*;

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

fn london() -> TimeZone {
    TimeZone::named("Europe/London").unwrap()
}

fn day(y: i64, m: u32, d: u32) -> i64 {
    days_from_civil(y, m, d)
}

/// Bounds as text, for readable failures.
fn text((a, b): (i64, i64)) -> (String, String) {
    (format_rfc3339(a), format_rfc3339(b))
}

fn of(p: &Period) -> (String, String) {
    text((p.from, p.to))
}

fn span(a: &str, b: &str) -> (String, String) {
    text((at(a), at(b)))
}

/// A billing day past a month's end falls on its last day: from the 31st,
/// 31 January to 28 February 2026 (29 February in 2028), then to 31 March;
/// from the 30th the same through February; the 1st is the calendar month.
#[test]
fn a_billing_cycle_from_the_31st_or_the_30th_runs_through_february() {
    for (b, on, from, to) in [
        (31, day(2026, 2, 15), day(2026, 1, 31), day(2026, 2, 28)),
        (31, day(2026, 1, 31), day(2026, 1, 31), day(2026, 2, 28)),
        (31, day(2026, 1, 30), day(2025, 12, 31), day(2026, 1, 31)),
        (31, day(2026, 2, 28), day(2026, 2, 28), day(2026, 3, 31)),
        (31, day(2026, 3, 30), day(2026, 2, 28), day(2026, 3, 31)),
        (31, day(2026, 4, 30), day(2026, 4, 30), day(2026, 5, 31)),
        (31, day(2028, 2, 28), day(2028, 1, 31), day(2028, 2, 29)),
        (31, day(2028, 2, 29), day(2028, 2, 29), day(2028, 3, 31)),
        (30, day(2026, 2, 15), day(2026, 1, 30), day(2026, 2, 28)),
        (30, day(2026, 2, 28), day(2026, 2, 28), day(2026, 3, 30)),
        (30, day(2028, 2, 29), day(2028, 2, 29), day(2028, 3, 30)),
        (30, day(2028, 2, 28), day(2028, 1, 30), day(2028, 2, 29)),
        (1, day(2026, 2, 15), day(2026, 2, 1), day(2026, 3, 1)),
        (1, day(2026, 12, 31), day(2026, 12, 1), day(2027, 1, 1)),
    ] {
        assert_eq!(billing_days(b, on), (from, to), "the {b}th, on day {on}");
    }
    // In the home's time zone, from local midnight to local midnight.
    let tz = london();
    let p = holding(&tz, Kind::Billing(31), at("2026-02-15T13:00:00Z"));
    assert_eq!(of(&p), span("2026-01-31T00:00:00Z", "2026-02-28T00:00:00Z"));
    let p = holding(&tz, Kind::Billing(31), at("2028-02-29T13:00:00Z"));
    assert_eq!(of(&p), span("2028-02-29T00:00:00Z", "2028-03-30T23:00:00Z"));
    assert_eq!(Kind::parse("billing", 31), Some(Kind::Billing(31)));
    assert_eq!(Kind::parse("fortnight", 1), None);
}

/// The period before, of each kind: the day, the week, the month, the year
/// and the billing cycle before, and as many hours as a chosen period has
/// ending at its start, across a change of the clocks too.
#[test]
fn the_period_before_of_each_kind() {
    let tz = london();
    let tue = at("2026-10-13T11:00:00Z");
    let before = |kind: Kind, t: i64| text(compared(&tz, &holding(&tz, kind, t), Compare::Previous));
    assert_eq!(
        before(Kind::Day, tue),
        span("2026-10-11T23:00:00Z", "2026-10-12T23:00:00Z")
    );
    assert_eq!(
        before(Kind::Week, tue),
        span("2026-10-04T23:00:00Z", "2026-10-11T23:00:00Z")
    );
    assert_eq!(
        before(Kind::Month, tue),
        span("2026-08-31T23:00:00Z", "2026-09-30T23:00:00Z")
    );
    assert_eq!(
        before(Kind::Year, tue),
        span("2025-01-01T00:00:00Z", "2026-01-01T00:00:00Z")
    );
    // January before December's month and year.
    assert_eq!(
        before(Kind::Month, at("2026-01-10T11:00:00Z")),
        span("2025-12-01T00:00:00Z", "2026-01-01T00:00:00Z")
    );
    // The billing cycle from 28 February (31st) before the one from 31 March.
    assert_eq!(
        before(Kind::Billing(31), at("2026-03-15T11:00:00Z")),
        span("2026-01-31T00:00:00Z", "2026-02-28T00:00:00Z")
    );
    assert_eq!(
        before(Kind::Billing(31), at("2026-04-02T11:00:00Z")),
        span("2026-02-28T00:00:00Z", "2026-03-30T23:00:00Z")
    );
    // A chosen period of 26 hours: the 26 hours before it.
    let p = chosen(at("2026-10-13T19:00:00Z"), at("2026-10-14T21:00:00Z"));
    assert_eq!(
        text(compared(&tz, &p, Compare::Previous)),
        span("2026-10-12T17:00:00Z", "2026-10-13T19:00:00Z")
    );
    // Sunday 25 October, 25 hours: the 25 hours before, by elapsed time.
    let p = chosen(at("2026-10-24T23:00:00Z"), at("2026-10-26T00:00:00Z"));
    assert_eq!(
        text(compared(&tz, &p, Compare::Previous)),
        span("2026-10-23T22:00:00Z", "2026-10-24T23:00:00Z")
    );
    // The day before a day of 23 hours and one of 25.
    assert_eq!(
        before(Kind::Day, at("2026-03-30T13:05:00Z")),
        span("2026-03-29T00:00:00Z", "2026-03-29T23:00:00Z")
    );
    assert_eq!(
        before(Kind::Day, at("2026-10-25T14:05:00Z")),
        span("2026-10-23T23:00:00Z", "2026-10-24T23:00:00Z")
    );
}

/// A year before: the same day, month and year, 29 February 2028 taking 28
/// February 2027; the week that holds `at`'s date a year before; the billing
/// cycle that starts in the same month a year before; a chosen period by
/// the same local dates and clock times.
#[test]
fn a_year_before_of_each_kind() {
    let tz = london();
    let leap = at("2028-02-29T14:05:00Z");
    let year_ago = |kind: Kind, t: i64| text(compared(&tz, &holding(&tz, kind, t), Compare::LastYear));
    assert_eq!(year_before(day(2028, 2, 29)), day(2027, 2, 28));
    assert_eq!(year_before(day(2028, 3, 1)), day(2027, 3, 1));
    assert_eq!(
        year_ago(Kind::Day, leap),
        span("2027-02-28T00:00:00Z", "2027-03-01T00:00:00Z")
    );
    assert_eq!(
        year_ago(Kind::Month, leap),
        span("2027-02-01T00:00:00Z", "2027-03-01T00:00:00Z")
    );
    assert_eq!(
        year_ago(Kind::Year, leap),
        span("2027-01-01T00:00:00Z", "2028-01-01T00:00:00Z")
    );
    // The week of Tuesday 29 February 2028: its Thursday, 2 March, a year
    // before is a Tuesday, of the week from Monday 1 March 2027.
    assert_eq!(
        year_ago(Kind::Week, leap),
        span("2027-03-01T00:00:00Z", "2027-03-08T00:00:00Z")
    );
    // The week of 23 to 29 November 2026, asked on its Monday or its
    // Saturday: 24 to 30 November 2025, the week of 26 November 2025.
    for day in ["2026-11-23T12:00:00Z", "2026-11-28T12:00:00Z"] {
        assert_eq!(
            year_ago(Kind::Week, at(day)),
            span("2025-11-24T00:00:00Z", "2025-12-01T00:00:00Z"),
            "{day}"
        );
    }
    // With the 30th: 30 January to 28 February 2029 meets 30 January to
    // 29 February 2028.
    let p = holding(&tz, Kind::Billing(30), at("2029-02-10T13:00:00Z"));
    assert_eq!(of(&p), span("2029-01-30T00:00:00Z", "2029-02-28T00:00:00Z"));
    assert_eq!(
        text(compared(&tz, &p, Compare::LastYear)),
        span("2028-01-30T00:00:00Z", "2028-02-29T00:00:00Z")
    );
    // A chosen period from 29 February 2028 14:00 to 1 March 15:00, local.
    let p = chosen(at("2028-02-29T14:00:00Z"), at("2028-03-01T15:00:00Z"));
    assert_eq!(
        text(compared(&tz, &p, Compare::LastYear)),
        span("2027-02-28T14:00:00Z", "2027-03-01T15:00:00Z")
    );
    // A local clock time a year before that the clocks skipped: the first
    // after it (01:30 on 30 March 2025 is 02:00 summer time).
    let p = chosen(at("2026-03-30T00:30:00Z"), at("2026-03-30T03:00:00Z"));
    assert_eq!(
        text(compared(&tz, &p, Compare::LastYear)),
        span("2025-03-30T01:00:00Z", "2025-03-30T03:00:00Z")
    );
}

/// A clock time on the night the clocks skip takes the first after it, the
/// moment they change; one on the night they come back twice takes its
/// first.
#[test]
fn a_clock_time_skipped_takes_the_change_and_one_twice_its_first() {
    let tz = london();
    let ms = |h: i64, m: i64| h * HOUR + m * 60_000;
    let t = |d, h, m| format_rfc3339(at_clock(&tz, d, ms(h, m)));
    assert_eq!(t(day(2026, 3, 29), 1, 30), "2026-03-29T01:00:00.000Z");
    assert_eq!(t(day(2026, 3, 29), 1, 0), "2026-03-29T01:00:00.000Z");
    assert_eq!(t(day(2026, 3, 29), 2, 0), "2026-03-29T01:00:00.000Z");
    assert_eq!(t(day(2026, 3, 29), 0, 59), "2026-03-29T00:59:00.000Z");
    assert_eq!(t(day(2026, 3, 29), 14, 5), "2026-03-29T13:05:00.000Z");
    assert_eq!(t(day(2026, 10, 25), 1, 30), "2026-10-25T00:30:00.000Z");
    assert_eq!(t(day(2026, 10, 25), 14, 5), "2026-10-25T14:05:00.000Z");
    assert_eq!(
        clock(&tz, at("2026-10-25T01:30:00Z")),
        (day(2026, 10, 25), ms(1, 30))
    );
}

fn cut_of(tz: &TimeZone, kind: Kind, how: Compare, now: &str) -> Option<String> {
    let now = at(now);
    let p = holding(tz, kind, now);
    cut(tz, &p, how, compared(tz, &p, how), now).map(format_rfc3339)
}

/// Monday 30 March 2026 at 14:05 meets Sunday 29 March, a day of 23 hours,
/// at 14:05 local; Sunday 25 October, of 25 hours, the Saturday at 14:05;
/// by local clock, not by the hours since midnight. A clock time skipped
/// the day compared takes 02:00, one that comes twice its first.
#[test]
fn the_cut_across_a_change_of_the_clocks() {
    let tz = london();
    let cut = |now| cut_of(&tz, Kind::Day, Compare::Previous, now);
    assert_eq!(
        cut("2026-03-30T13:05:00Z").as_deref(),
        Some("2026-03-29T13:05:00.000Z")
    );
    assert_eq!(
        cut("2026-10-25T14:05:00Z").as_deref(),
        Some("2026-10-24T13:05:00.000Z")
    );
    // Monday 01:30: Sunday's 01:30 never was, so 02:00 summer time.
    assert_eq!(
        cut("2026-03-30T00:30:00Z").as_deref(),
        Some("2026-03-29T01:00:00.000Z")
    );
    // Monday 26 October 01:30: Sunday's 01:30 came twice, the first in
    // summer time.
    assert_eq!(
        cut("2026-10-26T01:30:00Z").as_deref(),
        Some("2026-10-25T00:30:00.000Z")
    );
    // Sunday 25 October at the second 01:30 (winter time): Saturday 01:30.
    assert_eq!(
        cut("2026-10-25T01:30:00Z").as_deref(),
        Some("2026-10-24T00:30:00.000Z")
    );
    // A period that has ended is compared whole, one not begun is not cut.
    let p = holding(&tz, Kind::Day, at("2026-03-30T13:05:00Z"));
    let c = compared(&tz, &p, Compare::Previous);
    let previous = Compare::Previous;
    assert_eq!(super::cut(&tz, &p, previous, c, p.to), None);
    assert_eq!(super::cut(&tz, &p, previous, c, p.from - 1), None);
    assert_eq!(super::cut(&tz, &p, previous, c, p.from), Some(c.0));
}

/// A month asked on the 28th meets the previous month on its 28th, February
/// on its last day; on the 30th or 31st of March February counts whole (the
/// cut at its end); February on the 28th meets January's 28th. Never before
/// the compared period's start.
#[test]
fn a_month_meets_a_shorter_and_a_longer_one() {
    let tz = london();
    let cut = |now| cut_of(&tz, Kind::Month, Compare::Previous, now);
    // 28 March 2026, 14:05 winter time.
    assert_eq!(
        cut("2026-03-28T14:05:00Z").as_deref(),
        Some("2026-02-28T14:05:00.000Z")
    );
    // 30 and 31 March: February ended on 1 March's midnight.
    for now in ["2026-03-30T13:05:00Z", "2026-03-31T22:59:00Z"] {
        assert_eq!(cut(now).as_deref(), Some("2026-03-01T00:00:00.000Z"), "{now}");
    }
    // 28 February meets 28 January, a longer month.
    assert_eq!(
        cut("2026-02-28T14:05:00Z").as_deref(),
        Some("2026-01-28T14:05:00.000Z")
    );
    // 29 February 2028 a year before: February 2027 ended.
    assert_eq!(
        cut_of(&tz, Kind::Month, Compare::LastYear, "2028-02-29T14:05:00Z").as_deref(),
        Some("2027-03-01T00:00:00.000Z")
    );
    // The day 29 February 2028 meets 28 February 2027 at the same time.
    assert_eq!(
        cut_of(&tz, Kind::Day, Compare::LastYear, "2028-02-29T14:05:00Z").as_deref(),
        Some("2027-02-28T14:05:00.000Z")
    );
    // A billing cycle from 28 February (31st), on 30 March, its 31st day:
    // the cycle from 31 January (28 days) counts whole.
    assert_eq!(
        cut_of(&tz, Kind::Billing(31), Compare::Previous, "2026-03-30T13:05:00Z").as_deref(),
        Some("2026-02-28T00:00:00.000Z")
    );
}

/// A chosen period's `previous`, as many hours ending at its start, is cut
/// after as long as the asked one has run, whatever clock times the two
/// start at and whatever clock change lies between; a chosen period's
/// `last_year`, whose ends keep their clock times, by local day and clock.
#[test]
fn a_chosen_period_s_previous_is_cut_after_as_long() {
    let tz = london();
    let cut = |p: &Period, how: Compare, now: &str| {
        super::cut(&tz, p, how, compared(&tz, p, how), at(now)).map(format_rfc3339)
    };
    let previous = Compare::Previous;
    // From today's midnight to 15:00, asked at 14:05: 14 hours 5 minutes,
    // the 15 hours before from 09:00 the day before to 23:05.
    let p = chosen(at("2026-10-12T23:00:00Z"), at("2026-10-13T14:00:00Z"));
    assert_eq!(
        text(compared(&tz, &p, previous)),
        span("2026-10-12T08:00:00Z", "2026-10-12T23:00:00Z")
    );
    assert_eq!(
        cut(&p, previous, "2026-10-13T13:05:00Z").as_deref(),
        Some("2026-10-12T22:05:00.000Z")
    );
    // 26 hours from 13:00 local: after 1 hour 5 minutes, and after 21 hours.
    let p = chosen(at("2026-10-13T12:00:00Z"), at("2026-10-14T14:00:00Z"));
    assert_eq!(
        cut(&p, previous, "2026-10-13T13:05:00Z").as_deref(),
        Some("2026-10-12T11:05:00.000Z")
    );
    assert_eq!(
        cut(&p, previous, "2026-10-14T09:00:00Z").as_deref(),
        Some("2026-10-13T07:00:00.000Z")
    );
    // Three hours, asked after one; four, asked after one and a half.
    let p = chosen(at("2026-10-13T00:00:00Z"), at("2026-10-13T03:00:00Z"));
    assert_eq!(
        cut(&p, previous, "2026-10-13T01:00:00Z").as_deref(),
        Some("2026-10-12T22:00:00.000Z")
    );
    let p = chosen(at("2026-10-13T12:00:00Z"), at("2026-10-13T16:00:00Z"));
    assert_eq!(
        cut(&p, previous, "2026-10-13T13:30:00Z").as_deref(),
        Some("2026-10-13T09:30:00.000Z")
    );
    // 20 October to 30 November, across the autumn change (42 days and an
    // hour), asked on 28 November at 14:05: as long as it has run.
    let p = chosen(at("2026-10-19T23:00:00Z"), at("2026-11-30T00:00:00Z"));
    let c = compared(&tz, &p, previous);
    let now = at("2026-11-28T14:05:00Z");
    assert_eq!(
        super::cut(&tz, &p, previous, c, now).map(|t| t - c.0),
        Some(now - p.from)
    );
    // A year before: 29 February 2028 from 14:00 local, asked at 16:00,
    // meets 28 February 2027 at 16:00 local.
    let p = chosen(at("2028-02-29T14:00:00Z"), at("2028-03-01T15:00:00Z"));
    assert_eq!(
        cut(&p, Compare::LastYear, "2028-02-29T16:00:00Z").as_deref(),
        Some("2027-02-28T16:00:00.000Z")
    );
}

/// A year's months, a billing cycle's two, and only the months begun.
#[test]
fn a_period_s_months_are_cut_to_it() {
    let tz = london();
    let p = holding(&tz, Kind::Year, at("2026-06-01T01:00:00Z"));
    let all: Vec<i64> = (day(2026, 1, 1)..day(2027, 1, 1))
        .map(|d| midnight(&tz, d))
        .collect();
    let m = months(&tz, p.from, p.to, &all);
    assert_eq!(m.len(), 12);
    assert_eq!(text(m[0]), span("2026-01-01T00:00:00Z", "2026-02-01T00:00:00Z"));
    assert_eq!(text(m[2]), span("2026-03-01T00:00:00Z", "2026-03-31T23:00:00Z"));
    assert_eq!(text(m[11]), span("2026-12-01T00:00:00Z", "2027-01-01T00:00:00Z"));
    // Begun by 28 November: eleven.
    let begun: Vec<i64> = all
        .iter()
        .copied()
        .take_while(|s| *s <= at("2026-11-28T14:05:00Z"))
        .collect();
    assert_eq!(months(&tz, p.from, p.to, &begun).len(), 11);
    // A billing cycle from the 15th: 15 to 30 November, then 1 to 14 December.
    let p = holding(&tz, Kind::Billing(15), at("2026-11-20T01:00:00Z"));
    let days: Vec<i64> = (day(2026, 11, 15)..day(2026, 12, 15))
        .map(|d| midnight(&tz, d))
        .collect();
    let m: Vec<_> = months(&tz, p.from, p.to, &days).into_iter().map(text).collect();
    assert_eq!(
        m,
        vec![
            span("2026-11-15T00:00:00Z", "2026-12-01T00:00:00Z"),
            span("2026-12-01T00:00:00Z", "2026-12-15T00:00:00Z")
        ]
    );
    // A chosen period from mid-afternoon: the first month from its start.
    let (from, to) = (at("2026-10-31T15:00:00Z"), at("2026-11-02T15:00:00Z"));
    let days = [
        midnight(&tz, day(2026, 10, 31)),
        midnight(&tz, day(2026, 11, 1)),
        midnight(&tz, day(2026, 11, 2)),
    ];
    let m: Vec<_> = months(&tz, from, to, &days).into_iter().map(text).collect();
    assert_eq!(
        m,
        vec![
            span("2026-10-31T15:00:00Z", "2026-11-01T00:00:00Z"),
            span("2026-11-01T00:00:00Z", "2026-11-02T15:00:00Z")
        ]
    );
}

/// Two periods' rows are read once each hour: one after the other, a year
/// apart, or overlapping (a chosen period longer than a year).
#[test]
fn the_spans_read_hold_each_hour_once() {
    assert_eq!(spans((10, 20), None), vec![(10, 20)]);
    assert_eq!(spans((10, 20), Some((0, 10))), vec![(0, 10), (10, 20)]);
    assert_eq!(spans((100, 200), Some((0, 10))), vec![(0, 10), (100, 200)]);
    assert_eq!(spans((50, 150), Some((0, 100))), vec![(0, 100), (100, 150)]);
    assert_eq!(spans((0, 100), Some((20, 50))), vec![(0, 100)]);
}
