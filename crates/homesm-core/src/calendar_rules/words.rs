//! What the core says about the home's holiday from a calendar (api.md, "The
//! holiday from a calendar"), in each reader's language, from the
//! languages' files (`homesm-words`). The words of a holiday and its days are
//! the Presence page's own (`presence.holiday` in the UI's texts).

use homesm_base::time::civil_from_days;
use homesm_words::{fill, key, text};

/// What a question asks, for its words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Say {
    /// The event covers everyone: put the home on holiday?
    On,
    /// The event moved: move the holiday too?
    Move,
    /// The event was removed or cancelled: end the holiday?
    End,
    /// The calendar set it by itself: undo?
    Undo,
}

/// The notification's title: the holiday.
pub(crate) fn title(lang: &str) -> &'static str {
    text(lang, key!("holiday.title"))
}

/// What an event reads as to someone who sees it at `busy`.
pub(crate) fn covering_everyone(lang: &str) -> &'static str {
    text(lang, key!("holiday.covering_everyone"))
}

/// A holiday's days (local days since 1970, both counted): "3–10 August"
/// within one month, "28 July – 4 August" across two, the years named when
/// the days are not all in `this_year`.
pub(crate) fn days(lang: &str, first: i64, last: i64, this_year: i64) -> String {
    let (y1, m1, d1) = civil_from_days(first);
    let (y2, m2, d2) = civil_from_days(last);
    let year = y1 != this_year || y2 != this_year;
    if first == last {
        return homesm_words::date(lang, d1, m1, year.then_some(y1));
    }
    if (y1, m1) == (y2, m2) {
        return homesm_words::days(lang, d1, d2, m1, year.then_some(y1));
    }
    format!(
        "{} – {}",
        homesm_words::date(lang, d1, m1, (year && y1 != y2).then_some(y1)),
        homesm_words::date(lang, d2, m2, year.then_some(y2))
    )
}

/// A question's text: `event` is the event's title as the reader sees it,
/// `days` the holiday's days in the reader's words; `cut` when it was cut to
/// 90 days, which another sentence says.
pub(crate) fn message(lang: &str, say: Say, event: &str, days: &str, cut: bool) -> String {
    let pattern = match say {
        Say::On => key!("holiday.on"),
        Say::Move => key!("holiday.move"),
        Say::End => key!("holiday.end"),
        Say::Undo => key!("holiday.undo"),
    };
    let s = fill(text(lang, pattern), &[("event", event), ("days", days)]);
    if cut && matches!(say, Say::On | Say::Move | Say::Undo) {
        homesm_words::sentences(lang, &s, text(lang, key!("holiday.cut")))
    } else {
        s
    }
}

/// The answers a question offers: (action, its label).
pub(crate) fn actions(lang: &str, say: Say) -> Vec<(&'static str, &'static str)> {
    let answers = match say {
        Say::On => vec![
            ("holiday_on", key!("holiday.yes")),
            ("holiday_no", key!("holiday.no")),
        ],
        Say::Move => vec![
            ("holiday_move", key!("holiday.move_it")),
            ("holiday_keep", key!("holiday.keep")),
        ],
        Say::End => vec![
            ("holiday_end", key!("holiday.end_it")),
            ("holiday_keep", key!("holiday.keep")),
        ],
        Say::Undo => vec![("holiday_undo", key!("holiday.undo_it"))],
    };
    answers
        .into_iter()
        .map(|(id, label)| (id, text(lang, label)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(y: i64, m: u32, d: u32) -> i64 {
        homesm_base::time::days_from_civil(y, m, d)
    }

    #[test]
    fn the_holiday_in_four_languages() {
        let (a, b) = (day(2026, 8, 3), day(2026, 8, 10));
        assert_eq!(days("en", a, b, 2026), "3–10 August");
        assert_eq!(days("de", a, b, 2026), "3.–10. August");
        assert_eq!(days("pl", a, b, 2026), "3–10 sierpnia");
        assert_eq!(days("it", a, b, 2026), "3–10 agosto");
        assert_eq!(
            days("en", day(2026, 7, 28), day(2026, 8, 4), 2026),
            "28 July – 4 August"
        );
        assert_eq!(
            days("en", day(2026, 12, 28), day(2027, 1, 3), 2026),
            "28 December 2026 – 3 January 2027"
        );
        assert_eq!(
            message("en", Say::On, "Italy", "3–10 August", false),
            "Italy, 3–10 August, covers everyone who lives here. Put the home on Holiday for those days?"
        );
        assert!(message("de", Say::Move, "Italien", "4.–11. August", false).starts_with("Italien wurde auf"));
        assert!(message("pl", Say::End, "Włochy", "", false).ends_with("Zakończyć urlop?"));
        assert!(message("it", Say::Undo, "Italia", "3–10 agosto", true).ends_with("a 90 giorni."));
        assert_eq!(actions("de", Say::On)[0], ("holiday_on", "In den Urlaub"));
        assert_eq!(actions("xx", Say::Undo), vec![("holiday_undo", "Undo")]);
        assert_eq!(covering_everyone("pl"), "Wydarzenie obejmujące wszystkich");
        assert_eq!(title("it"), "Vacanza");
    }
}
