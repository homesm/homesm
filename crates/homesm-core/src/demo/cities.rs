//! The cities a demo's visitor can choose (docs/contracts/api.md, "The
//! visitor's city"): `cities.tsv` beside the story, a place a line, the
//! largest first, and `city-names.tsv`, how each of the app's languages names
//! some of them. Read at the start of a demo that has them, and by nothing
//! else. The door's page asks before there is a pass, so [`super::guard`]
//! answers here first, within limits of its own, and nothing that is typed
//! is kept or logged.
//!
//! What is searched are names from their beginning, in small letters without
//! accents ([`plain`]): one text of them all and an index of 12 bytes a name;
//! the two files stay as they were read.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use axum::extract::Request;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use homesm_base::time::machine_ms;
use homesm_words::LANGUAGES;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::door::{Counted, Rate};
use super::tried;
use crate::api::ApiError;
use crate::core::lock;

/// The address.
pub const PATH: &str = "/api/v1/demo/cities";
/// The files, in the story's folder.
const FILE: &str = "cities.tsv";
const NAMES: &str = "city-names.tsv";
/// The files, in bytes, and the places in them.
const MAX_FILE: u64 = 4 * 1024 * 1024;
const MAX_PLACES: usize = 60_000;
/// Places in an answer.
const ANSWERS: usize = 6;
/// Characters that are searched for.
const TYPED: std::ops::RangeInclusive<usize> = 2..=60;
/// Of so many letters a name that is the whole of what was typed comes first.
const WHOLE_FROM: usize = 3;
/// A place that shares its name is told by one of the so many largest.
const LARGE: usize = 5000;
/// Searches from one address and from all together: a person who types, and
/// not so many that the demo itself has to wait.
const EACH: Rate = (60, Duration::from_millis(500));
const ALL: Rate = (300, Duration::from_millis(10));
/// Where the home is without a choice.
const HOME: (&str, [u8; 2]) = ("London", *b"GB");

/// Letters that are written with a mark, or are a form of another, after the
/// one they are searched as.
const LETTERS: &str = "aàáâãäåāăąǎạảấầẩẫậắằẳẵặ cçćĉċč dďđðḍḏḑḓ eèéêëēĕėęěẹẻẽếềểễệǝəɛ gĝğġģǧǥ hĥħḥḧḩḫẖ iìíîïĩīĭįıǐḯỉịɩ jĵ kķḱḳ \
lĺļľłḷḻ nñńņňǹṅṉ oòóôõöøōŏőơǒọỏốồổỗộớờởỡợɔɵ rŕŗřṟ sśŝşšșṣ tţťțṭ uùúûüũūŭůűųưǔṳụủứừửữự vṽ wŵẁẃẅ yýÿŷỳỵỷỹ zźżžẓẕƶ \
αάἀἁἄἅὰ εέἐἑἔἕὲ ηήἠἡἤἥὴῆ ιίϊΐἰἱἴἵὶ οόὀὁὄὅὸ υύϋΰὐὑὔὕὺῡ ωώὠὡὤὥὼῶ аӑӓ гѓґ еёѐӗ жӂӝ зӟ иѝйӣӥ іїӀ кќ оӧ уўӯӱӳ чӵ";

/// Each of [`LETTERS`] with the one it is searched as, in order.
static SEARCHED_AS: LazyLock<Vec<(char, char)>> = LazyLock::new(|| {
    let mut all: Vec<(char, char)> = LETTERS
        .split_whitespace()
        .filter_map(|l| Some((l.chars().next()?, l)))
        .flat_map(|(of, l)| l.chars().skip(1).map(move |c| (c, of)))
        .collect();
    all.sort_unstable();
    all
});

/// A letter without its mark; none for what is only a mark.
fn letter(c: char) -> Option<char> {
    match c {
        '\0'..='\x7f' => Some(c),
        '\u{300}'..='\u{36f}' | '\u{483}'..='\u{487}' => None,
        _ => Some(
            SEARCHED_AS
                .binary_search_by_key(&c, |(x, _)| *x)
                .ok()
                .and_then(|i| SEARCHED_AS.get(i))
                .map_or(c, |(_, of)| *of),
        ),
    }
}

/// A name as it is searched: small letters without their marks, one blank
/// between words, nothing of its dots and apostrophes. A Korean syllable is
/// its letters, so that it is found while it is being typed.
fn plain(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut gap = false;
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_whitespace() || matches!(c, '-' | '‐' | '–') {
            gap = true;
            continue;
        }
        let Some(c) = letter(c).filter(|c| {
            !matches!(
                c,
                '.' | '\'' | '’' | '‘' | 'ʻ' | 'ʼ' | '(' | ')' | '´' | '\u{384}'
            )
        }) else {
            continue;
        };
        if std::mem::take(&mut gap) && !out.is_empty() {
            out.push(' ');
        }
        match c {
            'ß' => out.push_str("ss"),
            'æ' | 'ǣ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            '가'..='힣' => {
                let n = u32::from(c) - 0xac00;
                let last = (n % 28 != 0).then_some(0x11a7 + n % 28);
                let letters = [Some(0x1100 + n / 588), Some(0x1161 + n % 588 / 28), last];
                out.extend(letters.into_iter().flatten().filter_map(char::from_u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// Whose name a name is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The one the list has for the place.
    Main,
    Other,
    /// What a language of the app calls it, by its place in `LANGUAGES`.
    Of(u8),
}

/// A name in the index: where it stands as it is searched and as it is
/// written, and which place has it.
#[derive(Debug, Clone, Copy)]
struct Name {
    searched: u32,
    written: u32,
    place: u16,
    kind: Kind,
}

/// How well a name fits what was typed, the smallest best: not in the language
/// asked for, not the list's own, not written as typed; and where it stands.
type Best = (bool, bool, bool, u32);

/// A place: where its line begins, its country, and where it is in
/// hundredths of a degree, as the list has it.
#[derive(Debug, Clone, Copy)]
struct Place {
    line: u32,
    country: [u8; 2],
    latitude: i16,
    longitude: i16,
}

/// A line of the list: name, country, latitude, longitude, time zone, other
/// names.
fn fields(line: &str) -> Option<[&str; 6]> {
    let mut f = line.split('\t');
    let all = [f.next()?, f.next()?, f.next()?, f.next()?, f.next()?, f.next()?];
    (f.next().is_none() && !all[0].is_empty()).then_some(all)
}

impl Place {
    fn read(line: u32, [_, country, latitude, longitude, ..]: &[&str; 6]) -> Option<Place> {
        let hundredths = |text: &str, most: f64| {
            let d: f64 = text.parse().ok().filter(|d: &f64| d.abs() <= most)?;
            Some((d * 100.0).round() as i16)
        };
        Some(Place {
            line,
            country: <[u8; 2]>::try_from(country.as_bytes())
                .ok()
                .filter(|c| c.iter().all(u8::is_ascii_uppercase))?,
            latitude: hundredths(latitude, 90.0)?,
            longitude: hundredths(longitude, 180.0)?,
        })
    }

    /// How far it is to another, near enough to tell which of two is nearer.
    fn far(&self, o: &Place) -> f64 {
        let degrees = |a: i16, b: i16| (f64::from(a) - f64::from(b)) / 100.0;
        let north = f64::from(self.latitude) / 100.0;
        let east = degrees(o.longitude, self.longitude) * north.to_radians().cos();
        degrees(o.latitude, self.latitude).hypot(east)
    }
}

/// The list, searched as a visitor types.
pub struct Cities {
    /// Both files as they were read, the list first.
    text: String,
    /// The names as they are searched, a line each.
    searched: String,
    /// In the order of what is searched.
    names: Vec<Name>,
    /// The largest first.
    places: Vec<Place>,
    /// What a language calls a place: where that is written.
    called: BTreeMap<(u16, u8), u32>,
    asked: Mutex<Counted>,
}

/// What a request says.
#[derive(Deserialize)]
struct Asked {
    q: Option<String>,
    #[serde(default)]
    lang: String,
}

fn read(path: &Path) -> Result<Option<String>, String> {
    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(failed(e)),
        Ok(m) if m.len() > MAX_FILE => Err(format!("{}: more than {MAX_FILE} bytes", path.display())),
        Ok(_) => std::fs::read_to_string(path).map(Some).map_err(failed),
    }
}

impl Cities {
    /// The list beside the story in `folder`; none where there is none. One
    /// that is not as it must be is left out, with a line in the log.
    pub(super) fn beside(folder: &Path) -> Option<Cities> {
        let of = || {
            let Some(list) = read(&folder.join(FILE))? else {
                return Ok(None);
            };
            let names = read(&folder.join(NAMES))?.unwrap_or_default();
            Cities::of(list, &names).map(Some)
        };
        of().unwrap_or_else(|e: String| {
            tracing::warn!("the demo's visitors choose no city: {e}");
            None
        })
    }

    fn of(mut text: String, called: &str) -> Result<Cities, String> {
        if !text.ends_with('\n') {
            text.push('\n');
        }
        let begins = text.len();
        text.push_str(called);
        text.shrink_to_fit();
        let mut c = Cities {
            text: String::new(),
            searched: String::new(),
            names: Vec::new(),
            places: Vec::new(),
            called: BTreeMap::new(),
            asked: Mutex::new(Counted::new(EACH, Some(ALL))),
        };
        let at = |of: &str| u32::try_from(of.as_ptr().addr() - text.as_ptr().addr()).unwrap_or_default();
        let (list, called) = text.split_at(begins);
        let mut by_name = HashMap::new();
        for (i, line) in list.lines().enumerate() {
            let wrong = || format!("{FILE}, line {}: not a place", i + 1);
            let f = fields(line).ok_or_else(wrong)?;
            let nr = u16::try_from(i)
                .ok()
                .filter(|_| i < MAX_PLACES)
                .ok_or_else(wrong)?;
            c.places.push(Place::read(at(line), &f).ok_or_else(wrong)?);
            let [name, country, .., others] = f;
            by_name.entry((name, country)).or_insert(nr);
            c.add(name, at(name), nr, Kind::Main);
            for other in others.split('|').filter(|o| !o.is_empty()) {
                c.add(other, at(other), nr, Kind::Other);
            }
        }
        let mut lines = called.lines();
        let languages: Vec<Option<u8>> = lines
            .next()
            .unwrap_or_default()
            .split('\t')
            .skip(2)
            .map(language)
            .collect();
        for (i, line) in lines.enumerate() {
            let mut f = line.split('\t');
            let nr = f.next().zip(f.next()).and_then(|of| by_name.get(&of).copied());
            let nr = nr.ok_or_else(|| format!("{NAMES}, line {}: no place of the list", i + 2))?;
            for (l, name) in languages.iter().zip(f).filter(|(_, n)| !n.is_empty()) {
                if let Some(l) = *l {
                    c.called.insert((nr, l), at(name));
                    c.add(name, at(name), nr, Kind::Of(l));
                }
            }
        }
        drop(by_name);
        let searched = std::mem::take(&mut c.searched);
        c.names
            .sort_by(|a, b| line_at(&searched, a.searched).cmp(line_at(&searched, b.searched)));
        c.names.shrink_to_fit();
        c.places.shrink_to_fit();
        c.searched = searched;
        c.searched.shrink_to_fit();
        c.text = text;
        Ok(c)
    }

    fn add(&mut self, name: &str, written: u32, place: u16, kind: Kind) {
        let p = plain(name);
        if p.is_empty() {
            return;
        }
        let searched = u32::try_from(self.searched.len()).unwrap_or_default();
        self.names.push(Name {
            searched,
            written,
            place,
            kind,
        });
        self.searched.push_str(&p);
        self.searched.push('\n');
    }

    fn place(&self, nr: u16) -> Option<&Place> {
        self.places.get(usize::from(nr))
    }

    /// A name as it is written.
    fn written(&self, at: u32) -> &str {
        up_to(&self.text, at, &['\t', '|', '\n'])
    }

    /// What a language calls a place.
    fn name_in(&self, nr: u16, lang: Option<u8>) -> Option<&str> {
        let own = lang.and_then(|l| self.called.get(&(nr, l)));
        own.map(|at| self.written(*at))
            .or_else(|| self.place(nr).map(|p| self.written(p.line)))
    }

    /// The names that begin with `plain`.
    fn beginning(&self, plain: &str) -> impl Iterator<Item = &Name> {
        let from = self
            .names
            .partition_point(|n| line_at(&self.searched, n.searched) < plain);
        let there = self.names.get(from..).unwrap_or_default().iter();
        there.take_while(move |n| line_at(&self.searched, n.searched).starts_with(plain))
    }

    /// The places whose names begin as `typed` does: first those whose whole
    /// name it is, then by the list's own name or the one in `lang`, then by
    /// any other, the largest first each time. Each has the name it was typed
    /// for.
    fn search(&self, typed: &str, lang: Option<u8>) -> Vec<Json> {
        // "Vienna, Austria": the city is what stands first.
        let typed = typed.split(',').next().unwrap_or_default().trim().to_lowercase();
        let q = plain(&typed);
        if q.is_empty() {
            return Vec::new();
        }
        let whole = q.chars().count() >= WHOLE_FROM || !q.is_ascii();
        let marked = !typed.is_ascii() && typed != q;
        // By place: how well it fits, and how well its best name does.
        let mut found: BTreeMap<u16, (u8, Best)> = BTreeMap::new();
        for n in self.beginning(&q) {
            let own = lang.is_some_and(|l| n.kind == Kind::Of(l));
            let name = self.written(n.written);
            let as_typed = {
                let mut small = name.chars().flat_map(char::to_lowercase);
                typed.chars().all(|c| small.next() == Some(c))
            };
            let main = n.kind == Kind::Main;
            let fits = match (whole && line_at(&self.searched, n.searched) == q, own) {
                (true, true) => 0,
                (true, false) => 1,
                // Typed with an accent, it is a name with that accent.
                _ if as_typed && marked || (own || main) && !marked => 2,
                _ => 3,
            };
            let name = (!own, !main, !as_typed, n.written);
            found
                .entry(n.place)
                .and_modify(|(f, best)| {
                    *f = fits.min(*f);
                    *best = name.min(*best);
                })
                .or_insert((fits, name));
        }
        let mut found: Vec<_> = found
            .into_iter()
            .map(|(p, (fits, (.., at)))| (fits, p, at))
            .collect();
        found.sort_unstable();
        let mut said: Vec<Json> = Vec::new();
        for (_, nr, at) in found {
            let Some(answer) = self.said(nr, self.written(at), true, lang) else {
                continue;
            };
            // Two that read the same are one to whoever chooses.
            let reads = |a: &Json| ["name", "country", "near"].map(|k| a[k].clone());
            if !said.iter().any(|a| reads(a) == reads(&answer)) {
                said.push(answer);
            }
            if said.len() == ANSWERS {
                break;
            }
        }
        said
    }

    fn said(&self, nr: u16, name: &str, near: bool, lang: Option<u8>) -> Option<Json> {
        let p = self.place(nr)?;
        let mut a = json!({
            "name": name,
            "country": std::str::from_utf8(&p.country).ok()?,
            "latitude": f64::from(p.latitude) / 100.0,
            "longitude": f64::from(p.longitude) / 100.0,
        });
        let near = if near { self.near(nr, p, name) } else { None };
        if let Some(near) = near.and_then(|n| self.name_in(n, lang)) {
            a["near"] = near.into();
        }
        Some(a)
    }

    /// The places that have this name.
    fn named(&self, name: &str) -> BTreeSet<u16> {
        let q = plain(name);
        self.beginning(&q)
            .take_while(|n| line_at(&self.searched, n.searched) == q)
            .map(|n| n.place)
            .collect()
    }

    /// The large city nearest to a place that shares its name with another
    /// one of its country.
    fn near(&self, nr: u16, p: &Place, name: &str) -> Option<u16> {
        let named = self.named(name);
        let of_country = |x: u16| self.place(x).filter(|o| o.country == p.country);
        if !named.iter().any(|x| *x != nr && of_country(*x).is_some()) {
            return None;
        }
        let large = u16::try_from(self.places.len().min(LARGE)).unwrap_or(u16::MAX);
        (0..large)
            .filter(|x| !named.contains(x))
            .filter_map(|x| Some((x, p.far(of_country(x)?))))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(x, _)| x)
    }

    /// The city the home stands in, where no other is chosen.
    fn home(&self) -> Option<u16> {
        (0..u16::try_from(self.places.len()).unwrap_or(u16::MAX)).find(|nr| {
            self.place(*nr)
                .is_some_and(|p| p.country == HOME.1 && self.written(p.line) == HOME.0)
        })
    }

    fn found(&self, asked: &Asked) -> Result<Vec<Json>, ApiError> {
        let lang = homesm_words::known(&asked.lang).and_then(language);
        match &asked.q {
            Some(q) if TYPED.contains(&q.trim().chars().count()) => Ok(self.search(q, lang)),
            Some(_) => Err(ApiError::bad_request("2 to 60 characters are searched for")),
            None => {
                let nr = self.home();
                let one = nr.and_then(|nr| self.said(nr, self.name_in(nr, lang)?, false, lang));
                Ok(one.into_iter().collect())
            }
        }
    }

    /// The answer to a request for [`PATH`].
    pub(super) fn answer(&self, req: Request) -> Response {
        let (parts, _) = req.into_parts();
        let found = lock(&self.asked)
            .one_more(machine_ms(), tried::counted_for(&parts))
            .and_then(|()| {
                let asked = axum::extract::Query::<Asked>::try_from_uri(&parts.uri)
                    .map_err(|_| ApiError::bad_request("q, what was typed, and lang"))?;
                self.found(&asked)
            });
        match found {
            // The same for everyone who asks the same.
            Ok(cities) => (
                [(header::CACHE_CONTROL, "public, max-age=604800")],
                axum::Json(json!({ "cities": cities })),
            )
                .into_response(),
            Err(e) => e.into_response(),
        }
    }

    /// What the list takes in memory, in bytes.
    #[cfg(test)]
    fn bytes(&self) -> usize {
        self.text.capacity()
            + self.searched.capacity()
            + self.names.capacity() * size_of::<Name>()
            + self.places.capacity() * size_of::<Place>()
    }
}

/// What stands in `text` from `at` to the first of `ends`.
fn up_to<'a>(text: &'a str, at: u32, ends: &[char]) -> &'a str {
    let from = usize::try_from(at)
        .ok()
        .and_then(|at| text.get(at..))
        .unwrap_or_default();
    from.split(ends).next().unwrap_or(from)
}

/// The rest of a line of `text`, from `at`.
fn line_at(text: &str, at: u32) -> &str {
    up_to(text, at, &['\n'])
}

fn language(tag: &str) -> Option<u8> {
    LANGUAGES
        .iter()
        .position(|l| *l == tag)
        .and_then(|i| u8::try_from(i).ok())
}

#[cfg(test)]
mod tests;
