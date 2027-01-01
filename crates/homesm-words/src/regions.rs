//! What a reader's tag says beyond the language: the country whose way of
//! writing numbers and dates they read, their clock and their unit of
//! temperatures, as BCP 47's `-u-` extension names them
//! (`de-u-hc-h12-mu-fahrenhe-rg-atzzzz`). [`locale`] makes such a tag, every
//! function of this crate that writes for a reader takes one, and a tag that
//! says nothing of it is the language's own way.

/// How numbers and the clock are written in some countries.
struct Way {
    decimal: &'static str,
    group: &'static str,
    /// The digits from which a number is grouped.
    group_from: usize,
    /// Whether a day has twice twelve hours.
    twelve: bool,
    /// The countries by their ISO 3166-1 codes, each once, and before a
    /// country a language whose readers write it so there (`fr-CH`).
    of: &'static str,
}

/// Printed by `tests/regions.mjs`.
const WAYS: [Way; 15] = [
    Way {
        decimal: ".",
        group: ",",
        group_from: 4,
        twelve: true,
        of: "AE AG AQ AS AU BB BD BH BM BQ BS BT CA CC CU CW en-CY DM DO EG EH ER ET FJ FM GD GH GM GT \
             GU GY HK HM HN HT IN IQ JM JO KH KI KN KP KR KW KY LC LR LS MH MO MP MV MW MX MY en-NA NI \
             NZ OM PA PE PG PH PK PR PS PW PY QA SA SB SD SG SL SO SS SV SY SZ TC TD TK TO TT TV TW UM \
             US VC VG VI VU WS YE ZM",
    },
    Way {
        decimal: ".",
        group: ",",
        group_from: 4,
        twelve: false,
        of: "AF AI en-BI es-BR BW BZ en-CC CK en-CM CN CX FK GB GG GI GS IE IL IM IO IR JE JP KE KM LK \
             MG ML MM MN MS MT en-MU en-MV NE NF NG NP NR NU PN en-RW en-SC SH SX TH en-TK en-TV TZ UG \
             ZW",
    },
    Way {
        decimal: ",",
        group: ".",
        group_from: 4,
        twelve: false,
        of: "AD en-AT AW AZ BA BE BI nl-BQ BR CF nl-CW DE DK en-ES FO GL HR ID IS en-IT de-IT LA LU MA \
             MD ME MK NL en-PL RO RS RW en-SI SN SR nl-SX TR VN sr-Latn-XK",
    },
    Way {
        decimal: ",",
        group: "\u{202f}",
        group_from: 4,
        twelve: false,
        of: "fr-BE BF fr-BI BJ BL CD fr-CF CG CI CM FR GA en-GE GF GN GP fr-GQ fr-HT fr-KM MC MF fr-MG \
             fr-ML MQ MU NC fr-NE PF PM RE fr-RW SC fr-SN TF TG WF YT",
    },
    Way {
        decimal: ",",
        group: "\u{a0}",
        group_from: 4,
        twelve: false,
        of: "AO AT AX BV BY fr-CA CZ en-EE FI en-HU KG KZ LT en-LV NO en-PT RU SE SJ SK TJ TM UA UZ ZA",
    },
    Way {
        decimal: ",",
        group: "\u{a0}",
        group_from: 5,
        twelve: false,
        of: "AM BG pt-CH CV EE GE pt-GQ GW HU pt-LU LV MZ PL PT ST TL XK",
    },
    Way {
        decimal: ",",
        group: ".",
        group_from: 4,
        twelve: true,
        of: "AR BN BO CL CO CY DZ EC GR LB LY MR es-PY TN UY VE",
    },
    Way {
        decimal: ",",
        group: "\u{202f}",
        group_from: 4,
        twelve: true,
        of: "DJ fr-DZ fr-MR fr-SY fr-TD fr-TN fr-VU",
    },
    Way {
        decimal: ",",
        group: ".",
        group_from: 5,
        twelve: false,
        of: "ES GQ IT SI SM VA",
    },
    Way {
        decimal: ",",
        group: "\u{a0}",
        group_from: 5,
        twelve: true,
        of: "AL pt-MO",
    },
    Way {
        decimal: ".",
        group: "'",
        group_from: 4,
        twelve: false,
        of: "CH LI",
    },
    Way {
        decimal: ",",
        group: "\u{a0}",
        group_from: 4,
        twelve: true,
        of: "CR NA",
    },
    Way {
        decimal: ",",
        group: "'",
        group_from: 4,
        twelve: false,
        of: "fr-CH",
    },
    Way {
        decimal: ".",
        group: "'",
        group_from: 5,
        twelve: false,
        of: "it-CH",
    },
    Way {
        decimal: ",",
        group: ".",
        group_from: 5,
        twelve: true,
        of: "es-PH",
    },
];

/// Where English has the month before its day: "August 3". Printed by
/// `tests/regions.mjs`.
const MONTH_FIRST: &str = "AQ AS BI CA GU HM JP MH MP PH PR UM US VI";

/// What the `-u-` extension of a tag has for a key of two letters.
fn extension<'a>(tag: &'a str, key: &str) -> Option<&'a str> {
    let (_, u) = tag.split_once("-u-")?;
    u.split('-').skip_while(|x| *x != key).nth(1)
}

/// The way of a tag's country, for readers of its language.
fn way(tag: &str) -> Option<&'static Way> {
    let country = extension(tag, "rg")?.get(..2)?.to_ascii_uppercase();
    let own = format!("{}-{country}", crate::shown(tag));
    let of = |who: &str| WAYS.iter().find(|w| w.of.split(' ').any(|x| x == who));
    of(&own).or_else(|| of(&country))
}

/// The decimal sign, the one between thousands and the digits it starts at,
/// where a tag names a country.
pub(crate) fn signs(tag: &str) -> Option<(&'static str, &'static str, usize)> {
    way(tag).map(|w| (w.decimal, w.group, w.group_from))
}

/// Whether a tag's reader counts the day in twice twelve hours; none where
/// it says nothing of it.
pub(crate) fn twelve(tag: &str) -> Option<bool> {
    match extension(tag, "hc") {
        Some("h12") => Some(true),
        Some("h23") => Some(false),
        _ => way(tag).map(|w| w.twelve),
    }
}

/// Whether a tag's reader has the month before its day, in English.
pub(crate) fn month_first(tag: &str) -> bool {
    crate::shown(tag) == "en"
        && extension(tag, "rg")
            .and_then(|r| r.get(..2))
            .is_some_and(|r| MONTH_FIRST.split(' ').any(|c| c.eq_ignore_ascii_case(r)))
}

/// Whether a tag's reader reads temperatures in °F, not in °C.
pub fn fahrenheit(tag: &str) -> bool {
    extension(tag, "mu") == Some("fahrenhe")
}

/// Every country of the table, and every language in one.
#[cfg(test)]
pub(crate) fn countries() -> Vec<&'static str> {
    WAYS.iter().flat_map(|w| w.of.split(' ')).collect()
}

/// Whether HomeSM knows a country by this ISO 3166-1 code.
pub fn is_country(code: &str) -> bool {
    code.len() == 2 && WAYS.iter().any(|w| w.of.split(' ').any(|x| x == code))
}

/// A reader's tag: their language with what else they chose; the language
/// alone where they chose nothing and read °C.
pub fn locale(language: &str, country: Option<&str>, twelve: Option<bool>, fahrenheit: bool) -> String {
    let mut out = language.to_owned();
    let mut say = |key: &str, value: &str| {
        if !out.contains("-u-") {
            out.push_str("-u");
        }
        out.push('-');
        out.push_str(key);
        out.push('-');
        out.push_str(value);
    };
    if let Some(t) = twelve {
        say("hc", if t { "h12" } else { "h23" });
    }
    if fahrenheit {
        say("mu", "fahrenhe");
    }
    if let Some(c) = country {
        say("rg", &format!("{}zzzz", c.to_ascii_lowercase()));
    }
    out
}
