//! What a simulated language model answers: texts prepared in the home file
//! (`replies`), in groups by what a question has in it, each group's taken
//! in turn. A text may name the day's weather, which is then the one the
//! household's weather device tells, so that the two never contradict.

use crate::ahead::Today;
use crate::home::{DeviceSpec, ReplySpec};

/// Groups at most, and texts in one of them.
pub const MAX_GROUPS: usize = 16;
pub const MAX_TEXTS: usize = 40;
/// Characters of a text, and of a word asked for.
pub const MAX_TEXT: usize = 400;
pub const MAX_WORD: usize = 40;
/// Words a question must have for a group, at most.
pub const MAX_WORDS: usize = 2;

const HIGH: &str = "{high}";
const LOW: &str = "{low}";
const WEATHER: &str = "{weather}";

/// Checks a device's replies. `living`: whether the file has households,
/// whose weather a text can name.
pub fn check(d: &DeviceSpec, living: bool) -> Result<(), String> {
    if d.replies.len() > MAX_GROUPS {
        return Err(format!("replies: more than {MAX_GROUPS} groups"));
    }
    for (i, g) in d.replies.iter().enumerate() {
        if g.asked.is_empty() && i + 1 < d.replies.len() {
            return Err(
                "replies: only the last group is for every other question; the others say what is asked"
                    .into(),
            );
        }
        if g.asked.len() > MAX_WORDS {
            return Err(format!("replies: asked has 1 or {MAX_WORDS} words"));
        }
        if g.asked
            .iter()
            .any(|w| w.trim().is_empty() || w.chars().count() > MAX_WORD)
        {
            return Err(format!("replies: asked: a word has 1 to {MAX_WORD} characters"));
        }
        if g.say.is_empty() || g.say.len() > MAX_TEXTS {
            return Err(format!("replies: say has 1 to {MAX_TEXTS} texts"));
        }
        for text in &g.say {
            if text.trim().is_empty() || text.chars().count() > MAX_TEXT {
                return Err(format!("replies: a text has 1 to {MAX_TEXT} characters"));
            }
            let rest = [HIGH, LOW, WEATHER]
                .iter()
                .fold(text.clone(), |t, name| t.replace(name, ""));
            if rest.contains(['{', '}']) {
                return Err(format!(
                    "replies: {text:?}: a text can name {HIGH}, {LOW} and {WEATHER}, nothing else in braces"
                ));
            }
            if rest.len() != text.len() && !living {
                return Err(
                    "replies: a text names the weather of a household, and the file has no house".into(),
                );
            }
        }
    }
    Ok(())
}

/// The group for a question, and its number: the first whose words are all
/// in it, whatever their case.
pub fn group<'a>(replies: &'a [ReplySpec], question: &str) -> Option<(usize, &'a ReplySpec)> {
    let question = question.to_lowercase();
    replies
        .iter()
        .enumerate()
        .find(|(_, g)| g.asked.iter().all(|w| question.contains(&w.to_lowercase())))
}

/// A text with the day's weather in its places.
pub fn fill(text: &str, day: &Today) -> String {
    text.replace(HIGH, &degrees(day.high))
        .replace(LOW, &degrees(day.low))
        .replace(WEATHER, sky(day.condition))
}

/// Whole degrees, as one says them.
fn degrees(c: f64) -> String {
    let whole = c.round() as i64;
    let sign = if whole < 0 { "\u{2212}" } else { "" };
    format!("{sign}{}\u{a0}°C", whole.abs())
}

/// What a day has, in words that follow "today brings".
fn sky(condition: &str) -> &'static str {
    match condition {
        "clear" => "clear skies",
        "mostly_clear" => "mostly clear skies",
        "partly_cloudy" => "some sun, some clouds",
        "cloudy" => "cloudy skies",
        "fog" => "fog",
        "light_rain" => "light rain",
        "rain" => "rain",
        "heavy_rain" => "heavy rain",
        "sleet" => "sleet",
        "light_snow" => "light snow",
        "snow" => "snow",
        "heavy_snow" => "heavy snow",
        "thunderstorm" => "thunderstorms",
        _ => "a bit of everything",
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::types::DeviceType;

    fn with(replies: &str) -> DeviceSpec {
        let mut d = DeviceSpec::new(DeviceType::AiModel, "model", "Model", None);
        d.replies = serde_saphyr::from_str(replies).unwrap();
        d
    }

    #[test]
    fn a_question_finds_its_group_by_its_words() {
        let d = with("[{asked: [Kitchen, today], say: [a]}, {asked: [kitchen], say: [b]}, {say: [c]}]");
        check(&d, false).unwrap();
        let of = |q: &str| group(&d.replies, q).unwrap().0;
        assert_eq!(of("What is in the KITCHEN Today?"), 0);
        assert_eq!(of("Is the kitchen warm?"), 1);
        assert_eq!(of("Who are you?"), 2);
        assert!(group(&d.replies[..2], "Who are you?").is_none());
    }

    #[test]
    fn a_text_has_the_day_s_weather() {
        let day = |condition, high, low| Today { condition, high, low };
        assert_eq!(
            fill(
                "Today brings {weather}, from {low} to {high}.",
                &day("light_snow", 1.6, -2.7)
            ),
            "Today brings light snow, from \u{2212}3\u{a0}°C to 2\u{a0}°C."
        );
        assert_eq!(fill("{high}", &day("clear", -0.4, -3.0)), "0\u{a0}°C");
    }

    #[test]
    fn what_is_not_a_reply_is_refused() {
        let many = |n: usize, of: &str| vec![of; n].join(", ");
        for (replies, why) in [
            ("[{say: [a]}, {asked: [b], say: [b]}]".to_owned(), "only the last"),
            ("[{asked: [a, b, c], say: [a]}]".to_owned(), "1 or 2 words"),
            ("[{asked: [''], say: [a]}]".to_owned(), "a word has"),
            ("[{asked: [a], say: []}]".to_owned(), "texts"),
            (format!("[{{say: [{}]}}]", many(MAX_TEXTS + 1, "a")), "texts"),
            (format!("[{{say: [{}]}}]", "a".repeat(MAX_TEXT + 1)), "characters"),
            ("[{say: ['It is {time}.']}]".to_owned(), "nothing else in braces"),
            ("[{say: ['It is {high}.']}]".to_owned(), "no house"),
            (
                format!("[{}]", many(MAX_GROUPS + 1, "{asked: [a], say: [a]}")),
                "groups",
            ),
        ] {
            let e = check(&with(&replies), false).unwrap_err();
            assert!(e.contains(why), "{replies}: {e}");
        }
        check(&with("[{say: ['It is {high}.']}]"), true).unwrap();
    }
}
