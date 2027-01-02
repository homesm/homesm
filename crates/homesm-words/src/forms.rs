//! Numbers, money, times and dates as each language writes them, from the
//! `format.` texts of its file, as the app's own (`ui/src/text/format.ts`)
//! are from the browser; in the number signs, the clock and the order of the
//! country a reader's tag names (`regions.rs`).

use crate::regions::{month_first, signs, twelve};
use crate::{Key, fill, key, text};

/// A number with `digits` decimals, its thousands grouped.
pub fn number(lang: &str, x: f64, digits: usize) -> String {
    let s = format!("{:.*}", digits, x.abs());
    let (whole, part) = s.split_once('.').unwrap_or((s.as_str(), ""));
    let mut out = String::new();
    if x < 0.0 && s.bytes().any(|b| b.is_ascii_digit() && b != b'0') {
        out.push('-');
    }
    let (decimal, group, from) = signs(lang).unwrap_or_else(|| {
        (
            text(lang, key!("format.decimal")),
            text(lang, key!("format.group")),
            text(lang, key!("format.group_from")).parse().unwrap_or(4),
        )
    });
    // Some languages group from five digits on: 1234, 12 345.
    let grouped = whole.len() >= from;
    for (i, c) in whole.chars().enumerate() {
        if grouped && i > 0 && (whole.len() - i).is_multiple_of(3) {
            out.push_str(group);
        }
        out.push(c);
    }
    if !part.is_empty() {
        out.push_str(decimal);
        out.push_str(part);
    }
    out
}

/// An amount already written, with its currency's code: "EUR 14.20",
/// "14,20 EUR".
pub fn money(lang: &str, currency: &str, amount: &str) -> String {
    fill(
        text(lang, key!("format.money")),
        &[("currency", currency), ("amount", amount)],
    )
}

/// A time of day: "18:05", "18.05", "6:05 pm", "6:05 μ.μ.".
pub fn clock(lang: &str, hour: u32, minute: u32) -> String {
    let time = if twelve(lang).unwrap_or_else(|| text(lang, key!("format.clock")) == "12") {
        key!("format.time_12")
    } else {
        key!("format.time_24")
    };
    let h12 = (hour + 11) % 12 + 1;
    let half = if hour < 12 {
        key!("format.am")
    } else {
        key!("format.pm")
    };
    fill(
        text(lang, time),
        &[
            ("hh", &format!("{hour:02}")),
            ("h", &hour.to_string()),
            ("h12", &h12.to_string()),
            ("hh12", &format!("{h12:02}")),
            ("mm", &format!("{minute:02}")),
            ("half", text(lang, half)),
        ],
    )
}

/// A time given as `HH:MM`, as the language writes it; any other text as it is.
pub fn clock_text(lang: &str, time: &str) -> String {
    let parts = time
        .split_once(':')
        .and_then(|(h, m)| Some((h.parse().ok()?, m.parse().ok()?)));
    match parts {
        Some((h, m)) if h < 24 && m < 60 => clock(lang, h, m),
        _ => time.to_owned(),
    }
}

/// A month (1 to 12) by itself, as a title names it.
pub fn month(lang: &str, m: u32) -> &'static str {
    const KEYS: [Key; 12] = [
        key("format.month_1"),
        key("format.month_2"),
        key("format.month_3"),
        key("format.month_4"),
        key("format.month_5"),
        key("format.month_6"),
        key("format.month_7"),
        key("format.month_8"),
        key("format.month_9"),
        key("format.month_10"),
        key("format.month_11"),
        key("format.month_12"),
    ];
    text(lang, KEYS[(m.clamp(1, 12) - 1) as usize])
}

/// A month (1 to 12) as a date names it: "5. decembra", "5 грудня".
pub fn date_month(lang: &str, m: u32) -> &'static str {
    const KEYS: [Key; 12] = [
        key("format.date_month_1"),
        key("format.date_month_2"),
        key("format.date_month_3"),
        key("format.date_month_4"),
        key("format.date_month_5"),
        key("format.date_month_6"),
        key("format.date_month_7"),
        key("format.date_month_8"),
        key("format.date_month_9"),
        key("format.date_month_10"),
        key("format.date_month_11"),
        key("format.date_month_12"),
    ];
    text(lang, KEYS[(m.clamp(1, 12) - 1) as usize])
}

/// A day of the week, 0 Sunday to 6 Saturday.
pub fn weekday(lang: &str, d: u32) -> &'static str {
    const KEYS: [Key; 7] = [
        key("format.weekday_0"),
        key("format.weekday_1"),
        key("format.weekday_2"),
        key("format.weekday_3"),
        key("format.weekday_4"),
        key("format.weekday_5"),
        key("format.weekday_6"),
    ];
    text(lang, KEYS[(d % 7) as usize])
}

/// A day: "3 August", "3. avgusta", "8月3日"; with its year when one is given.
pub fn date(lang: &str, day: u32, m: u32, year: Option<i64>) -> String {
    let pattern = match year {
        Some(_) if month_first(lang) => "{month} {day}, {year}",
        None if month_first(lang) => "{month} {day}",
        Some(_) => text(lang, key!("format.date_year")),
        None => text(lang, key!("format.date")),
    };
    fill(
        pattern,
        &[
            ("day", &day.to_string()),
            ("month", date_month(lang, m)),
            ("year", &year.unwrap_or_default().to_string()),
        ],
    )
}

/// Days of one month: "3–10 August", "3.–10. August", "8月3日～10日".
pub fn days(lang: &str, from: u32, to: u32, m: u32, year: Option<i64>) -> String {
    let pattern = match year {
        Some(_) if month_first(lang) => "{month} {from}–{to}, {year}",
        None if month_first(lang) => "{month} {from}–{to}",
        Some(_) => text(lang, key!("format.days_year")),
        None => text(lang, key!("format.days")),
    };
    fill(
        pattern,
        &[
            ("from", &from.to_string()),
            ("to", &to.to_string()),
            ("month", date_month(lang, m)),
            ("year", &year.unwrap_or_default().to_string()),
        ],
    )
}

/// A day with its day of the week (0 Sunday): "Saturday 5 December".
pub fn weekday_date(lang: &str, week_day: u32, day: u32, m: u32) -> String {
    let pattern = if month_first(lang) {
        "{weekday}, {month} {day}"
    } else {
        text(lang, key!("format.weekday_date"))
    };
    fill(
        pattern,
        &[
            ("weekday", weekday(lang, week_day)),
            ("day", &day.to_string()),
            ("month", date_month(lang, m)),
        ],
    )
}
