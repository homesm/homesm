//! The few words the core itself says in chat, in the reader's language
//! (docs/contracts/api.md, "Chat kept in HomeSM", "The body"),
//! from the languages' files (`homesm-words`), addressing the reader as the
//! interface does (du, ti,
//! ти). The pages say the conversation's own lines and draw values
//! themselves; these words are only where the core writes text: a part's
//! `alt`, the name Family where the core names it, the core's own notices,
//! and what an alert says where it cannot be drawn. `{…}` is filled in by
//! the caller.
//!
//! A value in a part's `alt` is written plainly, the same in every
//! language ([`value`]): a number with its unit as stored, a time of day as
//! `HH:MM`, an instant in the home's time zone, a duration in hours, minutes
//! and seconds (`h`, `min`, `s`), an option by its id.

use homesm_base::time::{parse_duration, parse_rfc3339};
use serde_json::Value as Json;

use homesm_base::tz::TimeZone;
use homesm_words::key;

pub use homesm_words::fill;

use crate::groups::Preset;
use crate::model::Model;

homesm_words::words! {
    /// The words of one language.
    pub struct Words: "chat." {
        /// The home, as a mention names it: `@Home`.
        home,
        /// The conversation's members, as a mention names them: `@everyone`.
        everyone,
        /// A group the reader may not see.
        a_group,
        /// A thing of the home a message links that the reader may not see,
        /// by what it is.
        a_list,
        a_device,
        an_event,
        a_place,
        a_routine,
        a_scene,
        a_rule,
        /// The ready-made groups nobody renamed, by their preset, as the
        /// interface names them ([`Words::preset`]).
        group_hosts,
        group_young_ones,
        group_inner_circle,
        group_guests,
        /// Someone the home no longer knows.
        someone,
        /// The conversation of the whole home while it has no name of its own.
        family,
        /// The line for a message's picture where it cannot be shown (an alert,
        /// a saved file, a screen reader).
        picture,
        /// A camera's still the reader may not see, without the camera's name.
        camera_hidden,
        /// What an outside channel is told, never the words: `{who}`,
        /// `{conversation}`.
        told,
        /// The administrators' notice that someone was left out of Family: its
        /// title, and its message with `{who}` and `{with}`.
        left_out_title,
        left_out,
        /// Every member's notice of a coming erase of the home's chat: its
        /// title, and its message with `{who}` and `{when}`.
        erase_title,
        erase,
        /// ... and that it was taken back, with `{who}`.
        erase_back_title,
        erase_back,
        /// Every member's notice of a shorter keeping time: its title, and its
        /// message with `{when}`, `{messages}`, `{people}` and `{home}`, each a number of
        /// days ([`days`]).
        keep_title,
        keep,
        /// The administrators' notice that all of chat takes its share of the
        /// disk: its title and its message.
        full_title,
        full,
    }
}

impl Words {
    /// A ready-made group's name by its preset, as the interface says it.
    pub fn preset(&self, p: Preset) -> &'static str {
        match p {
            Preset::Hosts => self.group_hosts,
            Preset::YoungOnes => self.group_young_ones,
            Preset::InnerCircle => self.group_inner_circle,
            Preset::Guests => self.group_guests,
        }
    }
}

/// A group's name as a reader reads it: its own, else, for a ready-made
/// group nobody renamed, its preset's in the reader's language; none
/// for no group of the home.
pub fn group_name(m: &Model, reader: &str, group: &str) -> Option<String> {
    let g = m.groups.by_id.get(group)?;
    g.name
        .clone()
        .or_else(|| g.preset.map(|p| of(m, reader).preset(p).to_owned()))
}

/// The words of a language (`de`, `de-AT`, ...); English where it is not
/// known.
pub fn words(lang: &str) -> Words {
    Words::of(lang)
}

/// A number of days a chat keeps something: "30 days".
pub fn days(lang: &str, n: u64) -> String {
    let count = n.to_string();
    fill(
        homesm_words::counted(lang, key!("chat.days"), n),
        &[("count", &count)],
    )
}

/// The words a person reads.
pub fn of(m: &Model, person: &str) -> Words {
    words(&m.language_of(person))
}

/// A number as it is stored, without a trailing `.0`.
fn number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

/// A duration in hours, minutes and seconds: `1 h 30 min`, `45 s`; days
/// count as hours.
pub fn duration(ms: i64) -> String {
    let s = (ms / 1000).max(0);
    let (h, min, sec) = (s / 3600, s / 60 % 60, s % 60);
    let mut out: Vec<String> = Vec::new();
    if h > 0 {
        out.push(format!("{h} h"));
    }
    if min > 0 {
        out.push(format!("{min} min"));
    }
    if sec > 0 || out.is_empty() {
        out.push(format!("{sec} s"));
    }
    out.join(" ")
}

/// An instant in a time zone, to the minute, as a saved conversation has
/// it: `2026-11-24 18:05`.
pub fn instant(tz: &TimeZone, ms: i64) -> String {
    let c = tz.civil(ms);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        c.year, c.month, c.day, c.hour, c.minute
    )
}

/// An instant in a time zone, to the minute, for a reader's tag:
/// `24 November 2026 18:05`.
pub fn moment(lang: &str, tz: &TimeZone, ms: i64) -> String {
    let c = tz.civil(ms);
    format!(
        "{} {}",
        homesm_words::date(lang, c.day, c.month, Some(c.year)),
        homesm_words::clock(lang, c.hour, c.minute)
    )
}

/// A number with its unit for a reader's tag: a temperature in the unit
/// they read, to a tenth when it had to be converted.
fn measured(lang: &str, n: f64, unit: Option<&str>) -> String {
    let units = &homesm_base::catalogue::Catalogue::get().units;
    let read = match unit {
        Some("celsius" | "fahrenheit") if homesm_words::fahrenheit(lang) => Some("fahrenheit"),
        Some("celsius" | "fahrenheit") => Some("celsius"),
        u => u,
    };
    let n = match (unit.and_then(|u| units.unit(u)), read.and_then(|u| units.unit(u))) {
        (Some(from), Some(to)) if from.id != to.id => {
            let shown = (n * from.factor + from.offset - to.offset) / to.factor;
            (shown * 10.0).round() / 10.0
        }
        _ => n,
    };
    let plain = number(n);
    let digits = plain.split_once('.').map_or(0, |(_, d)| d.len());
    let n = homesm_words::number(lang, n, digits);
    match read {
        None => n,
        Some(u) => match units.unit(u).map(|x| x.symbol.as_str()) {
            Some("") => n,
            symbol => format!("{n} {}", symbol.unwrap_or(u)),
        },
    }
}

/// A value's words for a reader's tag (`ChatValue`), as the page would draw
/// it. Instants are in `tz`, the home's time zone.
pub fn value(lang: &str, v: &Json, tz: &TimeZone) -> String {
    let s = |k: &str| v.get(k).and_then(Json::as_str);
    if let Some(n) = v.get("number").and_then(Json::as_f64) {
        return measured(lang, n, s("unit"));
    }
    if let Some(d) = s("duration") {
        return parse_duration(d).map_or_else(|| d.to_owned(), duration);
    }
    if let Some(t) = s("instant") {
        return parse_rfc3339(t).map_or_else(|| t.to_owned(), |ms| moment(lang, tz, ms));
    }
    if let Some(t) = s("time") {
        return homesm_words::clock_text(lang, t.get(..5).unwrap_or(t));
    }
    s("option").unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_ready_made_groups_are_named_as_the_interface_names_them() {
        let texts = [
            ("en", include_str!("../../../../ui/src/text/en.ts")),
            ("de", include_str!("../../../../ui/src/text/locales/de.json")),
            ("pl", include_str!("../../../../ui/src/text/locales/pl.json")),
            ("it", include_str!("../../../../ui/src/text/locales/it.json")),
        ];
        for (l, text) in texts {
            for p in Preset::ALL {
                let name = words(l).preset(p);
                let key = format!("groups.preset_{}", p.as_str());
                let (json, ts) = (format!("\"{key}\": \"{name}\""), format!("'{key}': '{name}'"));
                assert!(
                    text.contains(&json) || text.contains(&ts),
                    "{l}: {key} is not {name}"
                );
            }
        }
    }

    #[test]
    fn each_language_its_words_and_english_where_the_table_lacks_one() {
        assert_eq!(words("de").family, "Familie");
        assert_eq!(words("de-AT").home, "Zuhause");
        assert_eq!(words("pl").everyone, "wszyscy");
        assert_eq!(words("it").a_group, "un gruppo");
        assert_eq!(words("xx"), words("en"));
        assert_eq!(words(""), words("en"));
        for l in homesm_words::LANGUAGES {
            let w = words(l);
            assert!(
                w.told.contains("{who}") && w.told.contains("{conversation}"),
                "{l}"
            );
            assert!(
                w.left_out.contains("{who}") && w.left_out.contains("{with}"),
                "{l}"
            );
            assert!(w.erase.contains("{who}") && w.erase.contains("{when}"), "{l}");
            assert!(w.erase_back.contains("{who}"), "{l}");
            for k in ["{when}", "{messages}", "{people}", "{home}"] {
                assert!(w.keep.contains(k), "{l} {k}");
            }
            for t in [
                w.erase_title,
                w.erase_back_title,
                w.keep_title,
                w.full_title,
                w.full,
            ] {
                assert!(!t.is_empty() && !t.contains('{'), "{l} {t}");
            }
        }
        assert_eq!((days("en", 1), days("pl", 31)), ("1 day".into(), "31 dni".into()));
        assert_eq!(
            fill(words("en").told, &[("who", "Amy"), ("conversation", "Family")]),
            "Amy wrote to you in Family"
        );
    }

    #[test]
    fn values_are_written_as_their_reader_reads_them() {
        let tz = TimeZone::utc();
        let us = homesm_words::locale("en", Some("US"), None, true);
        let at = homesm_words::locale("de", Some("AT"), None, false);
        let say = |lang: &str, v: Json| value(lang, &v, &tz);
        let warm = json!({ "number": 21.5, "unit": "celsius" });
        assert_eq!(say("en", warm.clone()), "21.5 °C");
        assert_eq!(say(&at, warm.clone()), "21,5 °C");
        assert_eq!(say(&us, warm), "70.7 °F");
        assert_eq!(say(&us, json!({ "number": 68, "unit": "fahrenheit" })), "68 °F");
        assert_eq!(say("de", json!({ "number": 68, "unit": "fahrenheit" })), "20 °C");
        assert_eq!(say("en", json!({ "number": 1250, "unit": "watt" })), "1,250 W");
        assert_eq!(say("en", json!({ "number": 2, "unit": "pieces" })), "2 pieces");
        assert_eq!(say("en", json!({ "number": 3.0 })), "3");
        assert_eq!(say("en", json!({ "duration": "PT1H30M" })), "1 h 30 min");
        assert_eq!(say("en", json!({ "duration": "PT45S" })), "45 s");
        assert_eq!(say("en", json!({ "duration": "P1DT2M5S" })), "24 h 2 min 5 s");
        assert_eq!(say("en", json!({ "time": "07:30:15" })), "07:30");
        assert_eq!(say(&us, json!({ "time": "19:30" })), "7:30 pm");
        let then = json!({ "instant": "2026-11-24T18:05:59.000Z" });
        assert_eq!(say("en", then.clone()), "24 November 2026 18:05");
        assert_eq!(say(&us, then.clone()), "November 24, 2026 6:05 pm");
        assert_eq!(say("ja", then), "2026年11月24日 18:05");
        assert_eq!(
            say(
                "en",
                json!({ "option": "eco", "capability": "mode", "field": "mode" })
            ),
            "eco"
        );
    }
}
