//! What the ready-made energy alerts say, in the reader's language
//! (alerts.rs) and from the languages' files (`homesm-words`), addressing
//! them as the interface does (du, ti, ти). Money stands beside the energy
//! (Decision 15). `{…}` is filled in here.

homesm_words::words! {
    /// The words of one language.
    pub struct Words: "alert." {
        /// A part left on: the title, with `{name}`.
        left_on_title,
        /// ... that drew more than its watts: `{name}`, `{watts}`, `{time}`,
        /// `{energy}`, `{money}` (with its separator, or nothing).
        left_on_power,
        /// ... a part with an estimate, on: `{name}`, `{time}`, `{energy}`,
        /// `{money}`.
        left_on_on,
        /// A meter of the whole home not heard: the title, and the message with
        /// `{name}` and `{time}`.
        meter_title,
        meter,
        /// The price above a level: the title with `{limit}`, the message with
        /// `{price}`, `{limit}`, `{energy}` and `{money}` (today so far).
        price_title,
        price,
        /// Far above usual: the title, and the message with `{energy}`,
        /// `{money}` (today so far) and `{percent}`.
        far_title,
        far,
        /// Water running: the title, and the message with `{time}`.
        water_title,
        water,
        /// Before a new capacity peak: the title, and the message of an hour
        /// and of a quarter hour, with `{projected}` and `{threshold}`.
        capacity_title,
        capacity_hour,
        capacity_quarter,
        /// A phase overloaded: the title with `{phase}`, the message with
        /// `{phase}`, `{percent}` and `{time}`.
        phase_title,
        phase,
        /// Solar below its forecast: the title, the message with `{percent}`.
        solar_title,
        solar,
        /// The three answers.
        look,
        normal,
        rule,
        /// Hours and minutes: `{h}`, `{m}`; minutes alone: `{m}`.
        hours,
        minutes,
        /// The units of energy and power as the language writes them.
        kwh,
        w,
        kw,
        /// Per kWh, after a price.
        per_kwh,
    }
}

/// The words of a language with the reader's tag, by which numbers and
/// money are written; English where the language is not known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub lang: String,
    words: Words,
}

impl std::ops::Deref for Said {
    type Target = Words;

    fn deref(&self) -> &Words {
        &self.words
    }
}

pub fn words(lang: &str) -> Said {
    Said {
        lang: lang.to_owned(),
        words: Words::of(lang),
    }
}

impl Said {
    /// A number with `digits` decimals, as the language writes it.
    pub fn number(&self, x: f64, digits: usize) -> String {
        homesm_words::number(&self.lang, x, digits)
    }

    /// Energy in kWh: two decimals below 1 kWh, one above.
    pub fn energy(&self, wh: f64) -> String {
        let kwh = wh / 1000.0;
        let digits = if kwh.abs() < 1.0 { 2 } else { 1 };
        format!("{} {}", self.number(kwh, digits), self.kwh)
    }

    /// Power in kW: two decimals below 10 kW, one from 10.
    pub fn kilowatts(&self, kw: f64) -> String {
        let digits = if kw.abs() < 10.0 { 2 } else { 1 };
        format!("{} {}", self.number(kw, digits), self.kw)
    }

    /// Power in whole watts.
    pub fn watts(&self, w: f64) -> String {
        format!("{} {}", self.number(w, 0), self.w)
    }

    /// An amount of money in its currency, with two decimals.
    pub fn money(&self, amount: f64, currency: &str) -> String {
        homesm_words::money(&self.lang, currency, &self.number(amount, 2))
    }

    /// A price per kWh: two decimals, three below 0.1.
    pub fn price(&self, price: f64, currency: &str) -> String {
        let digits = if price.abs() < 0.1 { 3 } else { 2 };
        let n = homesm_words::money(&self.lang, currency, &self.number(price, digits));
        format!("{n}{}", self.per_kwh)
    }

    /// A stretch of time in hours and minutes, the minutes rounded down.
    pub fn time(&self, ms: i64) -> String {
        let minutes = (ms / 60_000).max(0);
        let (h, m) = (minutes / 60, minutes % 60);
        if h == 0 {
            self.minutes.replace("{m}", &m.to_string())
        } else {
            self.hours
                .replace("{h}", &h.to_string())
                .replace("{m}", &m.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_language_its_words_and_english_where_the_table_lacks_one() {
        assert_eq!(words("de-AT").words, words("de").words);
        assert_eq!(words("xx").words, words("en").words);
        assert_eq!(words("").words, words("en").words);
        for l in homesm_words::LANGUAGES {
            let w = words(l);
            assert_eq!(w.lang, l);
            for (text, keys) in [
                (w.left_on_title, &["{name}"][..]),
                (
                    w.left_on_power,
                    &["{name}", "{watts}", "{time}", "{energy}", "{money}"],
                ),
                (w.left_on_on, &["{name}", "{time}", "{energy}", "{money}"]),
                (w.meter, &["{name}", "{time}"]),
                (w.price_title, &["{limit}"]),
                (w.price, &["{price}", "{limit}", "{energy}", "{money}"]),
                (w.far, &["{energy}", "{money}", "{percent}"]),
                (w.water, &["{time}"]),
                (w.capacity_hour, &["{projected}", "{threshold}"]),
                (w.capacity_quarter, &["{projected}", "{threshold}"]),
                (w.phase_title, &["{phase}"]),
                (w.phase, &["{phase}", "{percent}", "{time}"]),
                (w.solar, &["{percent}"]),
            ] {
                for k in keys {
                    assert!(text.contains(k), "{l}: {k} in {text}");
                }
            }
        }
        // Each language writes its numbers as the interface does.
        assert_eq!(words("en").money(0.631, "EUR"), "EUR 0.63");
        assert_eq!(words("de").money(0.631, "EUR"), "0,63 EUR");
        assert_eq!(words("de").energy(2_140.0), "2,1 kWh");
        assert_eq!(words("en").energy(420.0), "0.42 kWh");
        assert_eq!(words("en").time(3 * 3_600_000 + 5 * 60_000 + 59_000), "3 h 5 min");
        assert_eq!(words("it").time(40 * 60_000), "40\u{a0}min");
        assert_eq!(words("pl").price(0.4123, "EUR"), "0,41 EUR/kWh");
        assert_eq!(words("de").kilowatts(6.85), "6,85 kW");
        assert_eq!(words("it").kilowatts(12.34), "12,3 kW");
    }
}
