//! The readers of bringing in history, each format from a small file of
//! our own (`fixtures/`) in the shape of a public sample named beside it,
//! and every rule of api.md's "Bringing in history" case by case.

use homesm_base::time::parse_rfc3339;
use serde_json::Value as Json;

use super::*;

fn zone(name: &str) -> TimeZone {
    TimeZone::named(name).unwrap()
}

fn ask(zone: &TimeZone) -> Ask<'_> {
    Ask {
        format: Format::Auto,
        body: Body::Csv,
        zone,
        zone_given: false,
        column: None,
        kind: None,
        times: None,
        unit: None,
        decimal: None,
        dates: None,
        statistic: None,
        max_w: 43_000.0,
    }
}

/// Every hour may be given.
const ALL: Window = Window {
    from: i64::MIN / 4,
    until: i64::MAX / 4,
};

fn none(_: i64) -> bool {
    false
}

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

fn read_all(body: &[u8], ask: &Ask) -> Read {
    let r = read(body, ask, ALL, &none).unwrap();
    fits_the_contract(&r.answer);
    r
}

/// The hours read, as `(start, Wh)` to 0.001 Wh.
fn hours(r: &Read) -> Vec<(String, f64)> {
    r.hours
        .iter()
        .map(|h| (format_rfc3339(h.start), (h.wh * 1000.0).round() / 1000.0))
        .collect()
}

fn h(s: &str, wh: f64) -> (String, f64) {
    (format_rfc3339(at(s)), wh)
}

/// The answer as the contract has it (`EnergyImport`).
fn fits_the_contract(a: &EnergyImport) {
    let root: Json =
        serde_saphyr::from_str(include_str!("../../../../../contracts/api/openapi.yaml")).unwrap();
    let v = serde_json::to_value(a).unwrap();
    let mut problems = Vec::new();
    crate::energy::tests::conforms(
        &root["components"]["schemas"]["EnergyImport"],
        &v,
        &root,
        "",
        &mut problems,
    );
    assert!(problems.is_empty(), "{problems:#?}\n{v}");
}

// ------------------------------------------------------------------ each format

/// Octopus Energy (UK), the CSV of "Download your smart data" on the
/// consumption page: `Consumption (kWh), Start, End`, half hours with ISO
/// 8601 offsets, a space after each comma, values to 0.001 kWh, `0E-20` for
/// nothing, and half hours with nothing drawn left out (forums.
/// moneysavingexpert.com, "octopus energy my energy insights missing zeros
/// on csv files"; developer.octopus.energy, the consumption endpoint).
#[test]
fn octopus_half_hours_are_summed_into_hours() {
    let z = zone("Europe/London");
    let r = read_all(include_bytes!("fixtures/octopus.csv"), &ask(&z));
    assert_eq!(
        hours(&r),
        vec![
            h("2026-03-01T00:00:00Z", 225.0),
            h("2026-03-01T01:00:00Z", 0.0),
            h("2026-03-01T02:00:00Z", 400.0)
        ]
    );
    let a = &r.answer;
    assert_eq!(a.format, Some(FormatRead::SupplierCsv));
    assert_eq!(a.separator, Some(Separator::Comma));
    assert_eq!(a.decimal, Some(Decimal::Point));
    assert_eq!((a.unit, a.unit_named), (Some(Unit::KilowattHour), Some(true)));
    assert_eq!((a.energy, a.times), (Some(Kind::Interval), Some(Times::Start)));
    assert_eq!(a.interval_minutes, Some(30));
    assert_eq!(a.time_zone, None, "every time has its offset");
    assert_eq!((a.hours, a.wh), (3, 625.0));
    let uses: Vec<(Option<u32>, &str, Use)> = a
        .columns
        .iter()
        .map(|c| (c.index, c.name.as_str(), c.use_))
        .collect();
    assert_eq!(
        uses,
        vec![
            (Some(1), "Consumption (kWh)", Use::Energy),
            (Some(2), "Start", Use::Start),
            (Some(3), "End", Use::End)
        ]
    );
    assert_eq!(a.sample.len(), 3);
    assert_eq!(a.sample[0].start, "2026-03-01T00:00:00.000Z");
}

/// Octopus's newer download carries the costs beside the energy: they are
/// never the energy.
#[test]
fn octopus_costs_beside_the_energy_are_left_alone() {
    let z = zone("Europe/London");
    let body = "Consumption (kWh), Estimated Cost Inc. Tax (p), Standing Charge Inc. Tax (p), Start, End\n\
        0.300, 7.51, 0.00, 2026-07-01T00:00:00+01:00, 2026-07-01T00:30:00+01:00\n\
        0.200, 5.01, 0.00, 2026-07-01T00:30:00+01:00, 2026-07-01T01:00:00+01:00\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(hours(&r), vec![h("2026-06-30T23:00:00Z", 500.0)]);
}

/// A German grid operator's Lastgang, as Netze BW's portal gives it:
/// `Datum;Uhrzeit;Verbrauch (kWh);Zählerstand (kWh)` by quarter hour, with
/// semicolons and decimal commas (community.home-assistant.io, "Importing
/// CSV Data from digital electricity meter using Netze BW API"), here in
/// Windows-1252 with the meter's lines before the header and a sum line
/// after the hours, as spreadsheet programs leave them. The energy per
/// quarter is read before the meter's reading.
#[test]
fn a_german_lastgang_of_quarter_hours() {
    let z = zone("Europe/Vienna");
    let r = read_all(include_bytes!("fixtures/netze-bw.csv"), &ask(&z));
    assert_eq!(
        hours(&r),
        vec![
            h("2025-12-31T23:00:00Z", 400.0),
            h("2026-01-01T00:00:00Z", 1000.0)
        ]
    );
    let a = &r.answer;
    assert_eq!(a.separator, Some(Separator::Semicolon));
    assert_eq!(a.decimal, Some(Decimal::Comma));
    assert_eq!(a.interval_minutes, Some(15));
    assert_eq!(a.time_zone.as_deref(), Some("Europe/Vienna"));
    assert_eq!(a.energy, Some(Kind::Interval));
    assert_eq!(
        a.header.as_deref(),
        Some(&["Datum", "Uhrzeit", "Verbrauch (kWh)", "Zählerstand (kWh)"].map(String::from)[..])
    );
    assert!(
        a.columns
            .iter()
            .any(|c| c.name == "Verbrauch (kWh)" && c.use_ == Use::Energy)
    );
    assert!(!a.columns.iter().any(|c| c.name == "Zählerstand (kWh)"));
    // The sum line, named by its number as an editor counts the lines.
    assert_eq!(a.skipped.unreadable, 1);
    assert_eq!(
        a.skipped.lines,
        vec![Named {
            line: 13,
            why: Why::Time
        }]
    );
}

/// A Dutch supplier's meter readings with a day and a night register drawn
/// and two returned, as VanOns' (`afname stand normaal`, `afname stand dal`,
/// `invoeding stand …`) and Eneco's (`Meterstand hoogtarief (El 2)` …)
/// exports have them (github.com/patrickvorgers/Home-Assistant-Import-
/// Energy-Data, Datasources), by hour: the two registers drawn are summed
/// and their rise is the energy; the returned ones are never it.
#[test]
fn dutch_meter_readings_of_two_registers() {
    let z = zone("Europe/Amsterdam");
    let r = read_all(include_bytes!("fixtures/nl-meterstanden.csv"), &ask(&z));
    assert_eq!(
        hours(&r),
        vec![
            h("2026-02-28T23:00:00Z", 350.0),
            h("2026-03-01T00:00:00Z", 300.0),
            h("2026-03-01T01:00:00Z", 250.0)
        ]
    );
    let a = &r.answer;
    assert_eq!((a.energy, a.times), (Some(Kind::Reading), Some(Times::End)));
    let read: Vec<(&str, Use)> = a.columns.iter().map(|c| (c.name.as_str(), c.use_)).collect();
    assert_eq!(
        read,
        vec![
            ("Datum", Use::At),
            ("Tijd", Use::At),
            ("Meterstand afname normaal (kWh)", Use::Reading),
            ("Meterstand afname dal (kWh)", Use::Reading)
        ]
    );
}

/// An Austrian Netz-Portal's quarter hours with `Zeit von` and `Zeit bis`
/// beside one date (Linz Netz and Netz NÖ give a month's quarter hours as
/// CSV, 2,976 in a month of 31 days and four fewer in March: energiesparhaus.
/// at, "Viertelstundenwerte umrechnen"; Wiener Netze, the smart meter web
/// portal's fact sheet), over the night the clocks go forward: the quarter
/// that ends at 02:00 ends when they jump, and the day has 23 hours.
#[test]
fn an_austrian_portal_over_the_night_the_clocks_go_forward() {
    let z = zone("Europe/Vienna");
    let r = read_all(include_bytes!("fixtures/at-netz.csv"), &ask(&z));
    assert_eq!(
        hours(&r),
        vec![
            h("2026-03-28T23:00:00Z", 200.0),
            h("2026-03-29T00:00:00Z", 240.0),
            h("2026-03-29T01:00:00Z", 300.0)
        ]
    );
    assert_eq!(r.answer.skipped, Skipped::default());
    assert_eq!(r.answer.interval_minutes, Some(15));
    let uses: Vec<(&str, Use)> = r
        .answer
        .columns
        .iter()
        .map(|c| (c.name.as_str(), c.use_))
        .collect();
    assert_eq!(
        uses,
        vec![
            ("Datum", Use::Start),
            ("Zeit von", Use::Start),
            ("Zeit bis", Use::End),
            ("Verbrauch [kWh]", Use::Energy)
        ]
    );
}

/// A supplier's open smart meter data: an anonymised `id`, `timestamp` the
/// UTC start of each quarter hour in ISO 8601, and `value_kwh`.
#[test]
fn a_file_of_utc_quarter_hours() {
    let z = zone("Europe/Vienna");
    let r = read_all(include_bytes!("fixtures/utc-quarter-hours.csv"), &ask(&z));
    assert_eq!(
        hours(&r),
        vec![h("2026-01-15T00:00:00Z", 480.0), h("2026-01-15T01:00:00Z", 800.0)]
    );
    assert_eq!(r.answer.time_zone, None);
    assert_eq!(r.answer.unit_named, Some(true));
}

/// A number no time is written as, in a column of seconds or milliseconds
/// since 1970: its line is not read, the others are.
#[test]
fn a_time_past_every_year_is_not_read() {
    let z = zone("Europe/Vienna");
    let mut a = ask(&z);
    a.times = Some(Times::End);
    for wrong in [
        "99999999999999999999",
        "9223372036854775807",
        "7289654400000",
        "1e300",
    ] {
        let file = format!(
            "timestamp,kWh\n1768438800,0.5\n1768442400,0.25\n1768446000,0.75\n{wrong},0.5\n1768449600,1\n"
        );
        let r = read_all(file.as_bytes(), &a);
        assert_eq!(
            hours(&r),
            vec![
                h("2026-01-15T00:00:00Z", 500.0),
                h("2026-01-15T01:00:00Z", 250.0),
                h("2026-01-15T02:00:00Z", 750.0),
                h("2026-01-15T03:00:00Z", 1000.0),
            ],
            "{wrong}"
        );
        assert_eq!(r.answer.skipped.unreadable, 1, "{wrong}");
    }
}

/// Fluvius (BE), the consumption history by quarter hour from Mijn Fluvius:
/// `Van (datum);Van (tijdstip);Tot (datum);Tot (tijdstip);…;Register;Volume;
/// Eenheid;…`, a row per register (`Afname Dag`, `Afname Nacht`, `Injectie
/// Dag`, `Injectie Nacht`), `dd-mm-yyyy HH:MM:SS`, decimal commas (gist.
/// github.com/wvandeweyer, a Fluvius parser; patrickvorgers' FluviusData-
/// Prepare.py): the registers drawn are summed per quarter, the returned
/// ones left out and said.
#[test]
fn fluvius_registers_drawn_are_counted_and_returned_left_out() {
    let z = zone("Europe/Brussels");
    let r = read_all(include_bytes!("fixtures/fluvius.csv"), &ask(&z));
    assert_eq!(hours(&r), vec![h("2026-01-31T23:00:00Z", 240.0)]);
    let a = &r.answer;
    assert_eq!(a.skipped.other, 8);
    assert!(a.skipped.lines.is_empty(), "{:?}", a.skipped.lines);
    assert_eq!(
        a.registers,
        Some(Registers {
            counted: vec!["Afname Dag".into(), "Afname Nacht".into()],
            left_out: vec!["Injectie Dag".into(), "Injectie Nacht".into()],
        })
    );
    assert!(
        a.columns
            .iter()
            .any(|c| c.name == "Register" && c.use_ == Use::Register)
    );
    assert!(
        a.columns
            .iter()
            .any(|c| c.name == "Eenheid" && c.use_ == Use::Unit)
    );
    assert!(
        a.columns
            .iter()
            .any(|c| c.name == "Volume" && c.use_ == Use::Energy)
    );
    assert!(!a.columns.iter().any(|c| c.name == "EAN-code"));
    assert_eq!(a.unit_named, Some(true));
}

/// Home Assistant's `statistics` table as a database tool writes it out
/// (developers.home-assistant.io, the data reference "Statistics":
/// `metadata_id`, `start_ts` the period's start, `state` the sensor's value
/// at its end, `sum` the running total, its difference the energy): two
/// sensors, so one is named; two hours missing, their rise spread.
#[test]
fn home_assistants_statistics_table_as_csv() {
    let z = zone("Europe/Vienna");
    let body = include_bytes!("fixtures/ha-statistics.csv");
    let r = read_all(body, &ask(&z));
    assert_eq!(r.answer.problem, Some(Problem::SeveralStatistics));
    assert!(r.hours.is_empty());
    let offered: Vec<&str> = r.answer.statistics.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(offered, vec!["12", "13"], "offered for `statistic`");
    let mut a = ask(&z);
    a.statistic = Some("12");
    let r = read_all(body, &a);
    assert_eq!(
        hours(&r),
        vec![
            h("2026-03-01T01:00:00Z", 340.0),
            h("2026-03-01T02:00:00Z", 312.0),
            h("2026-03-01T03:00:00Z", 296.667),
            h("2026-03-01T04:00:00Z", 296.667),
            h("2026-03-01T05:00:00Z", 296.667)
        ]
    );
    assert_eq!(
        r.hours.iter().map(Hour::flags).collect::<Vec<_>>(),
        vec![
            flag::BROUGHT_IN,
            flag::BROUGHT_IN,
            flag::BROUGHT_IN | flag::SPREAD,
            flag::BROUGHT_IN | flag::SPREAD,
            flag::BROUGHT_IN | flag::SPREAD
        ]
    );
    let a = &r.answer;
    assert_eq!(a.format, Some(FormatRead::HaStatistics));
    assert_eq!(a.statistic.as_deref(), Some("12"));
    assert_eq!(a.spread_hours, Some(3));
    assert_eq!(a.skipped.other, 4, "the other sensor's rows");
    assert_eq!((a.unit, a.unit_named), (Some(Unit::KilowattHour), Some(false)));
    assert_eq!(a.time_zone, None, "the table keeps UTC");
    let uses: Vec<(&str, Use)> = a.columns.iter().map(|c| (c.name.as_str(), c.use_)).collect();
    assert_eq!(
        uses,
        vec![
            ("metadata_id", Use::Statistic),
            ("start_ts", Use::Start),
            ("sum", Use::Reading)
        ]
    );
    // A statistic the file does not have is the request's fault.
    let mut a = ask(&z);
    a.statistic = Some("99");
    assert!(matches!(
        read(body, &a, ALL, &none),
        Err(Refused::Invalid {
            field: "/statistic",
            ..
        })
    ));
}

/// The same rows as JSON, an array of the table's rows.
#[test]
fn home_assistants_statistics_table_as_json() {
    let z = zone("Europe/Vienna");
    let mut a = ask(&z);
    a.body = Body::Json;
    let r = read_all(include_bytes!("fixtures/ha-statistics.json"), &a);
    assert_eq!(r.hours.len(), 5);
    assert_eq!(hours(&r)[0], h("2026-03-01T01:00:00Z", 340.0));
    assert_eq!(r.answer.spread_hours, Some(3));
    assert_eq!(r.answer.statistic.as_deref(), Some("12"));
    // A JSON body is never a supplier's CSV, and JSON that is not JSON is
    // the request's fault.
    a.format = Format::SupplierCsv;
    assert!(matches!(
        read(b"[]", &a, ALL, &none),
        Err(Refused::Invalid { field: "/format", .. })
    ));
    a.format = Format::Auto;
    assert!(matches!(
        read(b"[{\"start_ts\": 1", &a, ALL, &none),
        Err(Refused::BadRequest(_))
    ));
    assert_eq!(
        read(b"\"text\"", &a, ALL, &none).unwrap().answer.problem,
        Some(Problem::UnknownFormat)
    );
}

/// The Import Statistics integration's file (github.com/klausj1/
/// homeassistant-statistics: `statistic_id`, `unit`, `start` as
/// `dd.mm.yyyy HH:MM` local to the given zone, `state` and `sum`, tab
/// separated by default) and its JSON (`timezone_identifier`, `entities`
/// with `id`, `unit` and `values` of `datetime`, `sum`, `state`).
#[test]
fn the_import_statistics_integrations_file_and_json() {
    let z = zone("Europe/Vienna");
    let r = read_all(include_bytes!("fixtures/ha-import-statistics.tsv"), &ask(&z));
    let want = vec![h("2026-03-01T00:00:00Z", 340.0), h("2026-03-01T01:00:00Z", 320.0)];
    assert_eq!(hours(&r), want);
    let a = &r.answer;
    assert_eq!(a.separator, Some(Separator::Tab));
    assert_eq!(
        a.decimal,
        Some(Decimal::Point),
        "a tab file whose numbers say a point"
    );
    assert_eq!((a.unit, a.unit_named), (Some(Unit::KilowattHour), Some(true)));
    assert_eq!(a.time_zone.as_deref(), Some("Europe/Vienna"));
    assert_eq!(a.statistic.as_deref(), Some("sensor.grid_energy"));

    // Its JSON in its own zone, read in UTC here unless the request names one.
    let utc = TimeZone::utc();
    let mut a = ask(&utc);
    a.body = Body::Json;
    let r = read_all(include_bytes!("fixtures/ha-import-statistics.json"), &a);
    assert_eq!(hours(&r), want);
    assert_eq!(r.answer.statistic.as_deref(), Some("sensor.grid_energy"));
    a.zone_given = true;
    let r = read_all(include_bytes!("fixtures/ha-import-statistics.json"), &a);
    assert_eq!(hours(&r)[0], h("2026-03-01T01:00:00Z", 340.0));
}

/// The integration's `delta` is the hour's energy itself.
#[test]
fn a_delta_is_the_hours_energy() {
    let z = TimeZone::utc();
    let body = "statistic_id,unit,start,delta\n\
        sensor.e,Wh,01.03.2026 00:00,410\n\
        sensor.e,Wh,01.03.2026 01:00,390\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(
        hours(&r),
        vec![h("2026-03-01T00:00:00Z", 410.0), h("2026-03-01T01:00:00Z", 390.0)]
    );
    assert_eq!(
        (r.answer.energy, r.answer.unit),
        (Some(Kind::Interval), Some(Unit::WattHour))
    );
}

// ------------------------------------------------------------------ the clocks

/// A quarter-hour Lastgang of the 23-hour day: 92 quarters, 23 hours.
#[test]
fn a_day_of_23_hours_gives_23_hours() {
    let z = zone("Europe/Vienna");
    let mut body = String::from("Datum;Zeit von;Zeit bis;Wert (kWh)\n");
    for q in 0..96 {
        let (h, m) = (q / 4, (q % 4) * 15);
        if h == 2 {
            continue; // the hour the clocks skip
        }
        let (eh, em) = if m == 45 { (h + 1, 0) } else { (h, m + 15) };
        body.push_str(&format!("29.03.2026;{h:02}:{m:02};{eh:02}:{em:02};0,100\n"));
    }
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(r.hours.len(), 23);
    assert!(r.hours.iter().all(|h| (h.wh - 400.0).abs() < 1e-6));
    assert_eq!(r.hours[0].start, at("2026-03-28T23:00:00Z"));
    assert_eq!(r.hours[22].start, at("2026-03-29T21:00:00Z"));
    assert_eq!(r.answer.skipped, Skipped::default());
    // A row of the skipped hour, as some exports write it, is refused.
    let body = body.replace(
        "29.03.2026;03:00;03:15;0,100\n",
        "29.03.2026;02:30;02:45;0,100\n29.03.2026;03:00;03:15;0,100\n",
    );
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(
        r.answer.skipped.lines,
        vec![Named {
            line: 10,
            why: Why::NoSuchTime
        }]
    );
}

/// A quarter-hour Lastgang of the 25-hour day with one time column and no
/// offsets: the quarters 02:00 to 02:45 come twice and are read by their
/// order, oldest first and newest first alike, so the day has 25 hours of
/// what each quarter holds.
#[test]
fn a_day_of_25_hours_read_by_order() {
    let z = zone("Europe/Vienna");
    // The quarters of 25 October 2026 local, each its own figure so a
    // misread shows: 100 Wh in the first 02:00 hour's, 200 in the second's.
    let mut rows = Vec::new();
    for q in 0..100 {
        let local = if q < 12 { q } else { q - 4 };
        let (h, m) = (local / 4, (local % 4) * 15);
        let wh = match q {
            8..=11 => 25,
            12..=15 => 50,
            _ => 10,
        };
        rows.push(format!("25.10.2026 {h:02}:{m:02};0,{wh:03}"));
    }
    for newest_first in [false, true] {
        let mut lines = rows.clone();
        if newest_first {
            lines.reverse();
        }
        let body = format!("Zeitstempel;Verbrauch (kWh)\n{}\n", lines.join("\n"));
        let r = read_all(body.as_bytes(), &ask(&z));
        assert_eq!(r.hours.len(), 25, "newest first: {newest_first}");
        let by: BTreeMap<i64, f64> = r.hours.iter().map(|h| (h.start, h.wh)).collect();
        // 02:00 summer time is 00:00 UTC, 02:00 winter time 01:00 UTC.
        assert!((by[&at("2026-10-25T00:00:00Z")] - 100.0).abs() < 1e-6, "{by:?}");
        assert!((by[&at("2026-10-25T01:00:00Z")] - 200.0).abs() < 1e-6, "{by:?}");
        assert!((by[&at("2026-10-24T22:00:00Z")] - 40.0).abs() < 1e-6);
        assert_eq!(r.answer.skipped.unreadable, 0, "{:?}", r.answer.skipped.lines);
    }
}

/// The same day by hour with ISO 8601 offsets is read by them, whatever
/// the order.
#[test]
fn a_day_of_25_hours_read_by_offsets() {
    let z = zone("Europe/Vienna");
    let body = "Start;End;Verbrauch (kWh)\n\
        2026-10-25T02:00:00+01:00;2026-10-25T03:00:00+01:00;0,2\n\
        2026-10-25T02:00:00+02:00;2026-10-25T02:00:00+01:00;0,1\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(
        hours(&r),
        vec![h("2026-10-25T00:00:00Z", 100.0), h("2026-10-25T01:00:00Z", 200.0)]
    );
}

/// India's +05:30: a local hour's energy is shared by the two UTC hours it
/// falls in, by time.
#[test]
fn a_local_hour_across_utc_hours_is_shared_by_time() {
    let z = zone("Asia/Kolkata");
    let body = "Date,Time,Consumption (kWh)\n2026-01-10,10:00,1.0\n2026-01-10,11:00,2.0\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(
        hours(&r),
        vec![
            h("2026-01-10T04:00:00Z", 500.0),
            h("2026-01-10T05:00:00Z", 1500.0),
            h("2026-01-10T06:00:00Z", 1000.0)
        ]
    );
}

// ------------------------------------------------------------------ readings

/// A meter reading lower than the one before is a reset: nothing counted
/// up to it, named by its line, counting going on from it.
#[test]
fn a_meter_reading_going_back_is_refused() {
    let z = TimeZone::utc();
    let body = "Zeitstempel;Zählerstand (kWh)\n\
        01.03.2026 00:00;100,0\n\
        01.03.2026 01:00;100,5\n\
        01.03.2026 02:00;3,0\n\
        01.03.2026 03:00;3,4\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(
        hours(&r),
        vec![h("2026-03-01T00:00:00Z", 500.0), h("2026-03-01T02:00:00Z", 400.0)]
    );
    assert_eq!(r.answer.skipped.resets, 1);
    assert_eq!(
        r.answer.skipped.lines,
        vec![Named {
            line: 4,
            why: Why::Reset
        }]
    );
}

/// A rise across missing readings is spread evenly up to 7 days; a longer
/// one is not counted.
#[test]
fn a_rise_across_missing_readings_is_spread_up_to_seven_days() {
    let z = TimeZone::utc();
    let body = "Datum;Uhrzeit;Zählerstand (kWh)\n\
        01.03.2026;00:00;10,0\n\
        01.03.2026;01:00;10,1\n\
        01.03.2026;04:00;10,7\n\
        20.03.2026;04:00;90,0\n\
        20.03.2026;05:00;90,3\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(
        hours(&r),
        vec![
            h("2026-03-01T00:00:00Z", 100.0),
            h("2026-03-01T01:00:00Z", 200.0),
            h("2026-03-01T02:00:00Z", 200.0),
            h("2026-03-01T03:00:00Z", 200.0),
            h("2026-03-20T04:00:00Z", 300.0)
        ]
    );
    assert_eq!(r.answer.spread_hours, Some(3));
    assert_eq!(r.answer.skipped.gaps, 1);
    assert_eq!(
        r.answer.skipped.lines,
        vec![Named {
            line: 5,
            why: Why::Gap
        }]
    );
}

// ------------------------------------------------------------------ what is not written

/// Hours the part has a row for (one brought in before) are never
/// replaced, and hours outside the window are not written; the sample says
/// which.
#[test]
fn stored_hours_and_hours_outside_the_window_are_skipped() {
    let z = zone("Europe/London");
    let body = include_bytes!("fixtures/octopus.csv");
    let stored = |h: i64| h == at("2026-03-01T01:00:00Z");
    let window = Window {
        from: at("2026-03-01T00:00:00Z"),
        until: at("2026-03-01T02:00:00Z"),
    };
    let r = read(body, &ask(&z), window, &stored).unwrap();
    fits_the_contract(&r.answer);
    assert_eq!(hours(&r), vec![h("2026-03-01T00:00:00Z", 225.0)]);
    let a = &r.answer;
    assert_eq!((a.skipped.stored, a.skipped.out_of_range), (1, 1));
    assert_eq!((a.hours, a.wh), (1, 225.0));
    assert_eq!(a.first.as_deref(), Some("2026-03-01T00:00:00.000Z"));
    let why: Vec<Option<SampleSkipped>> = a.sample.iter().map(|s| s.skipped).collect();
    assert_eq!(
        why,
        vec![None, Some(SampleSkipped::Stored), Some(SampleSkipped::OutOfRange)]
    );
}

/// The window: from the same date 3 years before the local day of the
/// part's first counted hour to that day's midnight; today's without one.
#[test]
fn the_window_goes_three_years_back_from_the_first_counted_day() {
    let z = zone("Europe/Vienna");
    let w = window(&z, Some(at("2026-11-20T14:35:00Z")), at("2026-11-28T10:00:00Z"));
    assert_eq!(w.until, at("2026-11-19T23:00:00Z"));
    assert_eq!(w.from, at("2023-11-19T23:00:00Z"));
    let w = window(&z, None, at("2026-11-28T10:00:00Z"));
    assert_eq!(w.until, at("2026-11-27T23:00:00Z"));
    // 29 February takes 28 February three years before.
    let w = window(&z, Some(at("2028-02-29T12:00:00Z")), at("2028-03-01T00:00:00Z"));
    assert_eq!(w.from, at("2025-02-27T23:00:00Z"));
    // A first hour after now is now's day.
    let w = window(&z, Some(at("2027-01-01T00:00:00Z")), at("2026-11-28T10:00:00Z"));
    assert_eq!(w.until, at("2026-11-27T23:00:00Z"));
    assert!(w.holds(at("2026-11-27T22:00:00Z")));
    assert!(!w.holds(at("2026-11-27T23:00:00Z")));
}

/// At most 16 MiB: one byte more is refused, a file of 16 MiB is read.
#[test]
fn the_16_mib_limit() {
    let z = zone("Europe/London");
    let mut body = include_bytes!("fixtures/octopus.csv").to_vec();
    let pad = MAX_BYTES - body.len();
    body.extend(std::iter::repeat_n(b' ', pad - 1));
    body.push(b'\n');
    assert_eq!(body.len(), MAX_BYTES);
    assert_eq!(read_all(&body, &ask(&z)).hours.len(), 3);
    body.push(b'\n');
    assert_eq!(read(&body, &ask(&z), ALL, &none), Err(Refused::TooLarge));
}

/// Lines that do not read are named by their number, the first 20, each
/// with why; the rest of the file is read.
#[test]
fn an_unreadable_line_is_named_with_its_number() {
    let z = TimeZone::utc();
    let mut body = String::from("Datum;Uhrzeit;Verbrauch (kWh)\n");
    body.push_str("01.03.2026;00:00;0,1\n"); // 2
    body.push_str("01.03.2026;00:15;x\n"); // 3: number
    body.push_str("01.03.2026;00:30\n"); // 4: fields
    body.push_str("31.02.2026;00:45;0,1\n"); // 5: time
    body.push_str("01.03.2026;00:00;0,2\n"); // 6: twice
    body.push_str("01.03.2026;00:45;-0,1\n"); // 7: negative
    body.push_str("01.03.2026;01:00;20,0\n"); // 8: 80 kW, too fast
    for i in 0..14 {
        body.push_str(&format!("02.03.2026;{i:02}:7;0,1\n")); // 9 to 22: time
    }
    for q in 0..40 {
        body.push_str(&format!("03.03.2026;{:02}:{:02};0,1\n", q / 4, q % 4 * 15));
    }
    body.push_str("03.03.2026;23:7;0,1\n"); // 63: the 21st, counted, not named
    let r = read_all(body.as_bytes(), &ask(&z));
    let a = &r.answer;
    assert_eq!(
        a.skipped.lines[..6],
        [
            Named {
                line: 3,
                why: Why::Number
            },
            Named {
                line: 4,
                why: Why::Fields
            },
            Named {
                line: 5,
                why: Why::Time
            },
            Named {
                line: 6,
                why: Why::Twice
            },
            Named {
                line: 7,
                why: Why::Negative
            },
            Named {
                line: 8,
                why: Why::TooFast
            },
        ]
    );
    assert_eq!(
        a.skipped.lines[6],
        Named {
            line: 9,
            why: Why::Time
        }
    );
    assert_eq!(a.skipped.lines.len(), MAX_NAMED);
    assert_eq!(a.skipped.unreadable, 6 + 14 + 1);
    assert_eq!(r.hours.len(), 11);
    assert_eq!(hours(&r)[0], h("2026-03-01T00:00:00Z", 100.0));
    assert_eq!(hours(&r)[1], h("2026-03-03T00:00:00Z", 400.0));
}

/// A quarter read twice is refused; a register of the same quarter is not.
#[test]
fn an_interval_read_twice_is_refused() {
    let z = TimeZone::utc();
    let body = "Datum;Uhrzeit;Verbrauch (kWh)\n\
        01.03.2026;00:00;0,1\n\
        01.03.2026;00:15;0,1\n\
        01.03.2026;00:15;0,3\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(
        r.answer.skipped.lines,
        vec![Named {
            line: 4,
            why: Why::Twice
        }]
    );
    assert_eq!(hours(&r), vec![h("2026-03-01T00:00:00Z", 200.0)]);
}

// ------------------------------------------------------------------ guesses and problems

/// Figures without a unit that would draw more than the part's limit as
/// kWh are Wh, said as taken.
#[test]
fn a_unit_not_named_is_kwh_or_wh_by_the_parts_limit() {
    let z = TimeZone::utc();
    let body = "Zeitstempel;Wert\n01.03.2026 00:00;0,25\n01.03.2026 00:15;0,25\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(
        (r.answer.unit, r.answer.unit_named),
        (Some(Unit::KilowattHour), Some(false))
    );
    assert_eq!(hours(&r), vec![h("2026-03-01T00:00:00Z", 500.0)]);
    let body = "Zeitstempel;Wert\n01.03.2026 00:00;250\n01.03.2026 00:15;250\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(
        (r.answer.unit, r.answer.unit_named),
        (Some(Unit::WattHour), Some(false))
    );
    assert_eq!(hours(&r), vec![h("2026-03-01T00:00:00Z", 500.0)]);
    // Put right by the request.
    let mut a = ask(&z);
    a.unit = Some(Unit::KilowattHour);
    a.max_w = 10_000_000.0;
    let r = read_all(body.as_bytes(), &a);
    assert_eq!(hours(&r), vec![h("2026-03-01T00:00:00Z", 500_000.0)]);
}

/// Decimal marks: a number with both marks says which; otherwise the
/// separator's, unless the numbers say otherwise.
#[test]
fn the_decimal_mark() {
    assert_eq!(vote("1.234,5"), Some(Decimal::Comma));
    assert_eq!(vote("1,234.5"), Some(Decimal::Point));
    assert_eq!(vote("0,131"), Some(Decimal::Comma));
    assert_eq!(vote("0.131"), Some(Decimal::Point));
    assert_eq!(vote("1,234"), None);
    assert_eq!(vote("12345,678"), Some(Decimal::Comma));
    assert_eq!(number("1.234,5", Decimal::Comma), Some(1234.5));
    assert_eq!(number("1'234.5", Decimal::Point), Some(1234.5));
    assert_eq!(number("0E-20", Decimal::Point), Some(0.0));
    assert_eq!(number("inf", Decimal::Point), None);
    let z = TimeZone::utc();
    // A semicolon file of points.
    let body = "Zeitstempel;Verbrauch (kWh)\n01.03.2026 00:00;0.25\n01.03.2026 00:15;0.5\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(r.answer.decimal, Some(Decimal::Point));
    assert_eq!(hours(&r), vec![h("2026-03-01T00:00:00Z", 750.0)]);
}

/// Several columns that could be the energy: the file says so with its
/// header, and the request names one.
#[test]
fn several_columns_of_energy_are_named_by_the_request() {
    let z = TimeZone::utc();
    let body = "Zeitstempel;Wert;Wert\n01.03.2026 00:00;0,25;9,0\n01.03.2026 00:15;0,25;9,0\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(r.answer.problem, Some(Problem::SeveralEnergy));
    assert_eq!(r.answer.header.as_ref().map(Vec::len), Some(3));
    let mut a = ask(&z);
    a.column = Some("2");
    let r = read_all(body.as_bytes(), &a);
    assert_eq!(hours(&r), vec![h("2026-03-01T00:00:00Z", 500.0)]);
    a.column = Some("Gas");
    assert!(matches!(
        read(body.as_bytes(), &a, ALL, &none),
        Err(Refused::Invalid { field: "/column", .. })
    ));
    // A reading column named in place of the energy per interval.
    let body = "Datum;Uhrzeit;Verbrauch (kWh);Zählerstand (kWh)\n\
        01.03.2026;00:00;0,1;10,0\n01.03.2026;01:00;0,1;10,4\n";
    let mut a = ask(&z);
    a.column = Some("Zählerstand (kWh)");
    let r = read_all(body.as_bytes(), &a);
    assert_eq!(r.answer.energy, Some(Kind::Reading));
    assert_eq!(hours(&r), vec![h("2026-03-01T00:00:00Z", 400.0)]);
}

/// Files that give no hours say why.
#[test]
fn files_that_give_no_hours_say_why() {
    let z = TimeZone::utc();
    let problem_of = |body: &str| read_all(body.as_bytes(), &ask(&z)).answer.problem;
    assert_eq!(problem_of(""), Some(Problem::UnknownFormat));
    assert_eq!(problem_of("one column\n1\n2\n"), Some(Problem::UnknownFormat));
    assert_eq!(problem_of("Datum;Verbrauch (kWh)\n"), Some(Problem::Empty));
    assert_eq!(
        problem_of("Datum;Kosten (EUR)\n01.03.2026 00:00;0,5\n"),
        Some(Problem::NoEnergy)
    );
    assert_eq!(
        problem_of("Name;Verbrauch (kWh)\nKüche;0,5\nBad;0,7\n"),
        Some(Problem::NoTime)
    );
    assert_eq!(
        problem_of("Datum;Verbrauch (kWh)\n01.03.2026;5,1\n02.03.2026;4,9\n"),
        Some(Problem::IntervalTooLong)
    );
    assert_eq!(
        problem_of("Datum;Einspeisung (kWh)\n01.03.2026 00:00;0,5\n"),
        Some(Problem::NoEnergy)
    );
}

/// The request puts the times right: an end where a start was taken.
#[test]
fn times_put_right_by_the_request() {
    let z = TimeZone::utc();
    let body = "Zeitstempel;Verbrauch (kWh)\n01.03.2026 00:45;0,1\n01.03.2026 01:00;0,1\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(r.answer.times, Some(Times::Start));
    assert_eq!(
        hours(&r),
        vec![h("2026-03-01T00:00:00Z", 100.0), h("2026-03-01T01:00:00Z", 100.0)]
    );
    let mut a = ask(&z);
    a.times = Some(Times::End);
    let r = read_all(body.as_bytes(), &a);
    assert_eq!(r.answer.times, Some(Times::End));
    assert_eq!(hours(&r), vec![h("2026-03-01T00:00:00Z", 200.0)]);
    // An end column holding 24:00 is taken as ends by itself.
    let body = "Datum;Uhrzeit;Verbrauch (kWh)\n01.03.2026;23:45;0,1\n01.03.2026;24:00;0,3\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(r.answer.times, Some(Times::End));
    assert_eq!(hours(&r), vec![h("2026-03-01T23:00:00Z", 400.0)]);
}

/// Texts: UTF-16 with its mark, a UTF-8 mark, CRLF, an Excel `sep=` line.
#[test]
fn texts_and_line_ends() {
    let z = TimeZone::utc();
    let text = "Datum;Uhrzeit;Verbrauch (kWh)\r\n01.03.2026;00:00;0,1\r\n01.03.2026;00:15;0,1\r\n";
    let mut utf16 = vec![0xFF, 0xFE];
    for u in text.encode_utf16() {
        utf16.extend(u.to_le_bytes());
    }
    let mut bom = vec![0xEF, 0xBB, 0xBF];
    bom.extend(text.as_bytes());
    let sep = format!("sep=;\n{text}");
    for body in [utf16, bom, sep.into_bytes()] {
        let r = read_all(&body, &ask(&z));
        assert_eq!(hours(&r), vec![h("2026-03-01T00:00:00Z", 200.0)]);
    }
}

/// The answers fit the contract also when nothing was read.
#[test]
fn the_answer_of_a_problem_fits_the_contract() {
    let z = TimeZone::utc();
    let r = read_all(b"Zeitstempel;Wert;Wert\n01.03.2026 00:00;1;2\n", &ask(&z));
    assert_eq!(r.answer.problem, Some(Problem::SeveralEnergy));
    let v = serde_json::to_value(&r.answer).unwrap();
    assert_eq!(v["hours"], 0);
    assert_eq!(v["separator"], "semicolon");
    assert!(v.get("format").is_some());
}

/// A brought-in hour is written with its flag, and with `spread` when it
/// holds a share of a rise across missing readings; the API names them.
#[test]
fn the_flags_of_a_brought_in_hour() {
    let spread = Hour {
        start: 0,
        wh: 1.0,
        spread: true,
    };
    assert_eq!(spread.flags(), flag::BROUGHT_IN | flag::SPREAD);
    assert_eq!(
        crate::history::flag_words(spread.flags()),
        vec!["spread", "brought_in"]
    );
}

/// The Import Statistics document of two sensors offers both, by id with
/// their units.
#[test]
fn several_statistics_are_offered_with_their_units() {
    let z = TimeZone::utc();
    let mut a = ask(&z);
    a.body = Body::Json;
    let body = r#"{"entities": [
        {"id": "sensor.grid_energy", "unit": "kWh", "values": [{"datetime": "01.03.2026 00:00", "sum": 1.0}]},
        {"id": "sensor.cellar", "unit": "°C", "values": [{"datetime": "01.03.2026 00:00", "mean": 12.5}]}
    ]}"#
    .as_bytes();
    let r = read_all(body, &a);
    assert_eq!(r.answer.problem, Some(Problem::SeveralStatistics));
    assert_eq!(
        r.answer.statistics,
        vec![
            Statistic {
                id: "sensor.grid_energy".into(),
                unit: Some("kWh".into())
            },
            Statistic {
                id: "sensor.cellar".into(),
                unit: Some("°C".into())
            },
        ]
    );
    a.statistic = Some("sensor.grid_energy");
    assert_eq!(
        read_all(body, &a).answer.statistic.as_deref(),
        Some("sensor.grid_energy")
    );
}

/// `column` is read as a column's number first, as a UI sends it from
/// `columns[].index`: two columns sharing a header are told apart by it.
#[test]
fn a_column_is_named_by_its_number_first() {
    let z = TimeZone::utc();
    let body = "Zeitstempel;Wert;Wert\n01.03.2026 00:00;9,0;0,25\n01.03.2026 00:15;9,0;0,25\n";
    let mut a = ask(&z);
    a.column = Some("3");
    let r = read_all(body.as_bytes(), &a);
    assert_eq!(hours(&r), vec![h("2026-03-01T00:00:00Z", 500.0)]);
    a.column = Some("Wert");
    let r = read_all(body.as_bytes(), &a);
    assert_eq!(
        hours(&r),
        vec![h("2026-03-01T00:00:00Z", 18_000.0)],
        "by its header, the first"
    );
}

// ------------------------------------------------------------------ odd files and odd meters

/// Home Assistant's table of two sensors ordered by `metadata_id`: the
/// second's rows come after the first 300 lines, and each is read by its
/// own rows.
#[test]
fn a_statistic_past_the_first_lines_is_read_by_its_own_rows() {
    let z = TimeZone::utc();
    let base = at("2026-03-01T00:00:00Z") / 1000;
    let mut body = String::from("id,metadata_id,start_ts,state,sum\n");
    for i in 0..400 {
        body.push_str(&format!("{i},12,{}.0,{},{}\n", base + i * 3600, 100 + i, 10 + i));
    }
    for i in 0..10 {
        body.push_str(&format!(
            "{},13,{}.0,{},{}\n",
            400 + i,
            base + i * 3600,
            50.0 + 0.2 * i as f64,
            5.0 + 0.2 * i as f64
        ));
    }
    let mut a = ask(&z);
    a.statistic = Some("13");
    let r = read_all(body.as_bytes(), &a);
    assert_eq!(r.answer.problem, None);
    assert_eq!(r.hours.len(), 9);
    assert!((r.hours[0].wh - 200.0).abs() < 1e-6, "{:?}", hours(&r));
    // 5-minute rows of the short-term table far in the file keep their 5 minutes.
    let mut body = String::from("id,metadata_id,start_ts,state,sum\n");
    for i in 0..400 {
        body.push_str(&format!("{i},13,{}.0,1,1\n", base + i * 300));
    }
    for i in 0..25 {
        body.push_str(&format!(
            "{},12,{}.0,{},{}\n",
            400 + i,
            base + i * 300,
            10.0 + 0.1 * i as f64,
            10.0 + 0.1 * i as f64
        ));
    }
    let mut a = ask(&z);
    a.statistic = Some("12");
    let r = read_all(body.as_bytes(), &a);
    assert_eq!(r.answer.interval_minutes, Some(5));
    assert_eq!(
        hours(&r),
        vec![
            h("2026-03-01T00:00:00Z", 1100.0),
            h("2026-03-01T01:00:00Z", 1200.0),
            h("2026-03-01T02:00:00Z", 100.0)
        ]
    );
}

/// A statistic named by its `metadata_id` beside a `statistic_id` column;
/// the 101st statistic may be named, the list shows 100, ids
/// cut to 255 characters.
#[test]
fn any_statistic_of_the_file_may_be_named() {
    let z = TimeZone::utc();
    let base = at("2026-03-01T00:00:00Z") / 1000;
    let body = format!(
        "metadata_id,statistic_id,start_ts,sum\n12,sensor.grid,{}.0,1.0\n12,sensor.grid,{}.0,1.5\n13,sensor.gas,{}.0,7.0\n",
        base,
        base + 3600,
        base
    );
    let mut a = ask(&z);
    a.statistic = Some("12");
    let r = read_all(body.as_bytes(), &a);
    assert_eq!(hours(&r), vec![h("2026-03-01T01:00:00Z", 500.0)]);
    let mut body = String::from("statistic_id,start_ts,sum\n");
    for s in 1..=101 {
        body.push_str(&format!("{s},{base}.0,1.0\n{s},{}.0,1.25\n", base + 3600));
    }
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(r.answer.problem, Some(Problem::SeveralStatistics));
    assert_eq!(r.answer.statistics.len(), 100);
    let mut a = ask(&z);
    a.statistic = Some("101");
    let r = read_all(body.as_bytes(), &a);
    assert_eq!(hours(&r), vec![h("2026-03-01T01:00:00Z", 250.0)]);
    // The same in JSON, the table's rows as an array.
    let row = |m: u32, s: &str, t: i64, sum: f64| {
        format!("{{\"metadata_id\": {m}, \"statistic_id\": \"{s}\", \"start_ts\": {t}, \"sum\": {sum}}}")
    };
    let body = format!(
        "[{}, {}, {}]",
        row(12, "sensor.grid", base, 1.0),
        row(12, "sensor.grid", base + 3600, 1.5),
        row(13, "sensor.gas", base, 7.0)
    );
    let mut a = ask(&z);
    a.body = Body::Json;
    a.statistic = Some("12");
    let r = read_all(body.as_bytes(), &a);
    assert_eq!(hours(&r), vec![h("2026-03-01T01:00:00Z", 500.0)]);
    assert_eq!(r.answer.statistic.as_deref(), Some("12"));
    let long = "s".repeat(300);
    let body = format!("statistic_id,start_ts,sum\n{long},{base}.0,1\nb,{base}.0,1\n");
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(r.answer.statistics[0].id.chars().count(), 255);
}

/// A meter's number before the header, padded by Excel to the file's
/// fields, and a period with dates in it, are passed over.
#[test]
fn a_key_and_a_value_before_the_header_are_passed_over() {
    let z = TimeZone::utc();
    let body = "Zählernummer;12345678;;\nDatum;Uhrzeit;Zählerstand (Wh);\n\
        01.03.2026;00:00;12345000;\n01.03.2026;01:00;12345500;\n01.03.2026;02:00;12346250;\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(
        r.answer.header.as_deref(),
        Some(&["Datum", "Uhrzeit", "Zählerstand (Wh)", ""].map(String::from)[..])
    );
    assert_eq!(
        (r.answer.energy, r.answer.unit),
        (Some(Kind::Reading), Some(Unit::WattHour))
    );
    assert_eq!(
        hours(&r),
        vec![h("2026-03-01T00:00:00Z", 500.0), h("2026-03-01T01:00:00Z", 750.0)]
    );
    assert!(r.answer.skipped.lines.is_empty(), "{:?}", r.answer.skipped.lines);
    let body = "Zählpunkt;AT0010000000000000001000000000001;;\nZeitraum;01.03.2026;31.03.2026;\n\
        Datum;Zeit von;Zeit bis;Verbrauch [kWh]\n01.03.2026;00:00;00:15;0,1\n01.03.2026;00:15;00:30;0,1\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(
        r.answer.header.as_deref(),
        Some(&["Datum", "Zeit von", "Zeit bis", "Verbrauch [kWh]"].map(String::from)[..])
    );
    assert!(r.answer.skipped.lines.is_empty(), "{:?}", r.answer.skipped.lines);
    assert_eq!(hours(&r), vec![h("2026-03-01T00:00:00Z", 200.0)]);
}

/// "Meter reading" names readings, and figures under a plain header or none
/// that never fall and dwarf their steps are readings.
#[test]
fn readings_are_told_by_their_name_and_by_their_figures() {
    let z = TimeZone::utc();
    let want = vec![h("2026-03-01T00:00:00Z", 500.0), h("2026-03-01T01:00:00Z", 750.0)];
    for body in [
        "Date,Meter reading (kWh)\n2026-03-01 00:00,1000.0\n2026-03-01 01:00,1000.5\n2026-03-01 02:00,1001.25\n",
        "Zeitstempel;Wert\n01.03.2026 00:00;12345,000\n01.03.2026 01:00;12345,500\n01.03.2026 02:00;12346,250\n",
        "2026-03-01 00:00;1000,0\n2026-03-01 01:00;1000,5\n2026-03-01 02:00;1001,25\n",
    ] {
        let r = read_all(body.as_bytes(), &ask(&z));
        assert_eq!(r.answer.energy, Some(Kind::Reading), "{body}");
        assert_eq!(hours(&r), want, "{body}");
    }
}

/// `kind` puts the guess right either way, and the answer says whether the
/// kind was named (by the header or the request) or taken from the figures.
#[test]
fn the_kind_is_put_right_by_the_request() {
    let z = TimeZone::utc();
    let readings = "Zeitstempel;Wert\n01.03.2026 00:00;12345,000\n01.03.2026 01:00;12345,500\n01.03.2026 02:00;12346,250\n";
    let r = read_all(readings.as_bytes(), &ask(&z));
    assert_eq!(
        (r.answer.energy, r.answer.energy_named),
        (Some(Kind::Reading), Some(false))
    );
    let mut a = ask(&z);
    a.kind = Some(Kind::Interval);
    a.unit = Some(Unit::WattHour);
    let r = read_all(readings.as_bytes(), &a);
    assert_eq!(
        (r.answer.energy, r.answer.energy_named),
        (Some(Kind::Interval), Some(true))
    );
    assert_eq!(r.hours.len(), 3);
    let named = "Date,Meter reading (kWh)\n2026-03-01 00:00,1000.0\n2026-03-01 01:00,1000.5\n";
    let r = read_all(named.as_bytes(), &ask(&z));
    assert_eq!(
        (r.answer.energy, r.answer.energy_named),
        (Some(Kind::Reading), Some(true))
    );
    let intervals = "Zeitstempel;Wert\n01.03.2026 00:00;0,4\n01.03.2026 01:00;0,5\n01.03.2026 02:00;0,7\n";
    let r = read_all(intervals.as_bytes(), &ask(&z));
    assert_eq!(
        r.answer.energy,
        Some(Kind::Interval),
        "rising, but not dwarfing its steps"
    );
    let mut a = ask(&z);
    a.kind = Some(Kind::Reading);
    let r = read_all(intervals.as_bytes(), &a);
    assert_eq!(r.answer.energy, Some(Kind::Reading));
    assert_eq!(
        hours(&r),
        vec![h("2026-03-01T00:00:00Z", 100.0), h("2026-03-01T01:00:00Z", 200.0)]
    );
}

/// The 25-hour day's quarters with `Zeit von` and `Zeit bis`, the end on
/// the clock of the start or of the end: every quarter keeps its place.
#[test]
fn the_25_hour_day_with_starts_and_ends_keeps_every_quarter() {
    let z = zone("Europe/Vienna");
    for end_on_start_clock in [true, false] {
        let mut body = String::from("Datum;Zeit von;Zeit bis;Verbrauch (kWh)\n");
        for q in 0..100 {
            let local = if q < 12 { q } else { q - 4 };
            let (sh, sm) = (local / 4, local % 4 * 15);
            let (mut eh, em) = if sm == 45 { (sh + 1, 0) } else { (sh, sm + 15) };
            // The first 02:45 ends when the clocks go back: 03:00 summer time,
            // 02:00 winter time.
            if q == 11 && !end_on_start_clock {
                eh = 2;
            }
            body.push_str(&format!("25.10.2026;{sh:02}:{sm:02};{eh:02}:{em:02};0,100\n"));
        }
        let r = read_all(body.as_bytes(), &ask(&z));
        assert!(
            r.answer.skipped.lines.is_empty(),
            "{end_on_start_clock}: {:?}",
            r.answer.skipped.lines
        );
        assert_eq!(r.hours.len(), 25);
        assert!(
            r.hours.iter().all(|h| (h.wh - 400.0).abs() < 1e-6),
            "{:?}",
            hours(&r)
        );
    }
}

/// A line of more than 200 fields is refused, and a body of one endless
/// line reads nothing.
#[test]
fn a_line_of_more_than_200_fields_is_refused() {
    let z = TimeZone::utc();
    let body = format!(
        "Zeitstempel;Verbrauch (kWh)\n01.03.2026 00:00;0,5\n01.03.2026 00:15;0,5{}\n",
        ";".repeat(250)
    );
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(
        r.answer.skipped.lines,
        vec![Named {
            line: 3,
            why: Why::Fields
        }]
    );
    assert_eq!(hours(&r), vec![h("2026-03-01T00:00:00Z", 500.0)]);
    let r = read_all("a;".repeat(100_000).as_bytes(), &ask(&z));
    assert!(r.hours.is_empty());
    assert!(r.answer.header.as_ref().is_none_or(|h| h.len() <= 100));
}

/// The unit is guessed from each register's own steps, against
/// a household's 43 kW whatever the part's limit.
#[test]
fn the_unit_is_guessed_per_register_and_by_a_households_draw() {
    let z = TimeZone::utc();
    let mut body = String::from("Datum;Zeit;Register;Zählerstand\n");
    for q in 0..5 {
        let t = format!("01.03.2026;{:02}:{:02}", q / 4, q % 4 * 15);
        body.push_str(&format!(
            "{t};1.8.1;{}\n",
            format!("{:.3}", 12000.0 + 0.1 * q as f64).replace('.', ",")
        ));
        body.push_str(&format!(
            "{t};1.8.2;{}\n",
            format!("{:.3}", 5000.0 + 0.05 * q as f64).replace('.', ",")
        ));
    }
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(r.answer.unit, Some(Unit::KilowattHour));
    assert_eq!(hours(&r), vec![h("2026-03-01T00:00:00Z", 600.0)]);
    let body = "Zeitstempel;Wert\n01.03.2026 00:00;250\n01.03.2026 00:15;250\n01.03.2026 00:30;200\n01.03.2026 00:45;120\n";
    let mut a = ask(&z);
    a.max_w = 1_000_000.0;
    let r = read_all(body.as_bytes(), &a);
    assert_eq!(r.answer.unit, Some(Unit::WattHour));
    assert_eq!(hours(&r), vec![h("2026-03-01T00:00:00Z", 820.0)]);
}

/// A `(UTC)` mark on a date and a clock column makes the file's times UTC.
#[test]
fn a_utc_mark_on_any_time_column_makes_the_times_utc() {
    let z = zone("Europe/Vienna");
    let body = "Date (UTC);Time (UTC);Verbrauch (kWh)\n01.03.2026;00:00;0,1\n01.03.2026;00:15;0,1\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(hours(&r), vec![h("2026-03-01T00:00:00Z", 200.0)]);
    assert_eq!(r.answer.time_zone, None);
}

/// Month first when the file's dates say so.
#[test]
fn month_first_dates_are_told_by_the_file() {
    let z = TimeZone::utc();
    let body = "Zeitstempel;Verbrauch (kWh)\n03-12-2026 23:00;0,1\n03-13-2026 00:00;0,2\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(
        hours(&r),
        vec![h("2026-03-12T23:00:00Z", 100.0), h("2026-03-13T00:00:00Z", 200.0)]
    );
}

/// A file whose dates do not tell is day first, and `dates` puts it right.
#[test]
fn dates_are_put_right_by_the_request() {
    let z = TimeZone::utc();
    let body = "Zeitstempel;Verbrauch (kWh)\n03-04-2026 00:00;0,1\n03-04-2026 01:00;0,2\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(hours(&r)[0], h("2026-04-03T00:00:00Z", 100.0));
    let mut a = ask(&z);
    a.dates = Some(Dates::MonthDay);
    let r = read_all(body.as_bytes(), &a);
    assert_eq!(hours(&r)[0], h("2026-03-04T00:00:00Z", 100.0));
}

/// Readings 20 s apart keep every rise.
#[test]
fn readings_seconds_apart_keep_their_rise() {
    let z = TimeZone::utc();
    let mut body = String::from("Zeitstempel,Zählerstand (Wh)\n");
    for i in 0..31 {
        let t = at("2026-03-01T00:00:00Z") + i * 20_000;
        body.push_str(&format!("{},{}\n", format_rfc3339(t), 1000 + i));
    }
    let r = read_all(body.as_bytes(), &ask(&z));
    assert!(r.answer.skipped.lines.is_empty(), "{:?}", r.answer.skipped.lines);
    assert_eq!(hours(&r), vec![h("2026-03-01T00:00:00Z", 30.0)]);
    assert_eq!(r.answer.spread_hours, Some(0));
}

/// Home Assistant's `state` that starts again is a new cycle from 0.
#[test]
fn a_state_that_starts_again_is_a_new_cycle() {
    let z = TimeZone::utc();
    let body = "statistic_id,unit,start,state\n\
        sensor.day,kWh,01.03.2026 22:00,11.5\nsensor.day,kWh,01.03.2026 23:00,12.0\n\
        sensor.day,kWh,02.03.2026 00:00,0.4\nsensor.day,kWh,02.03.2026 01:00,0.9\n";
    let r = read_all(body.as_bytes(), &ask(&z));
    assert_eq!(r.answer.skipped.resets, 0);
    assert_eq!(
        hours(&r),
        vec![
            h("2026-03-01T23:00:00Z", 500.0),
            h("2026-03-02T00:00:00Z", 400.0),
            h("2026-03-02T01:00:00Z", 500.0)
        ]
    );
}

/// A file whose step changes from hours to quarter hours reads each line by
/// its own times.
#[test]
fn a_step_that_changes_partway_is_read_by_each_line() {
    let z = TimeZone::utc();
    let start = at("2026-03-01T00:00:00Z");
    let mut body = String::from("Zeitstempel,Verbrauch (kWh)\n");
    for i in 0..300 {
        body.push_str(&format!("{},0.4\n", format_rfc3339(start + i * HOUR)));
    }
    for i in 0..48 {
        body.push_str(&format!(
            "{},0.1\n",
            format_rfc3339(start + 300 * HOUR + i * 15 * MINUTE)
        ));
    }
    let r = read_all(body.as_bytes(), &ask(&z));
    assert!(r.answer.skipped.lines.is_empty(), "{:?}", r.answer.skipped.lines);
    assert_eq!(r.hours.len(), 312);
    assert!(r.hours.iter().all(|h| (h.wh - 400.0).abs() < 1e-6));
}

/// `format` stays with a problem, as what was tried; it is left out only
/// for `unknown_format`.
#[test]
fn a_problem_keeps_its_format_and_unknown_format_has_none() {
    let z = TimeZone::utc();
    let mut a = ask(&z);
    a.body = Body::Json;
    assert_eq!(read_all(b"\"text\"", &a).answer.format, None);
    let r = read_all(b"Zeitstempel;Wert;Wert\n01.03.2026 00:00;1;2\n", &ask(&z));
    assert_eq!(r.answer.format, Some(FormatRead::SupplierCsv));
}
