//! App passwords for calendar programs on other devices (docs/contracts/api.md,
//! "Calendars on other devices"; architecture.md, A93): one a device, made
//! only by its person for themselves, a person with a sign-in. Each has its
//! own login name, unique in the installation (`amy-ipad`, `amy-ipad-2`),
//! and a random secret of 140 bits shown once; the core keeps the secret's
//! SHA-256 in `secrets.db` (`calendar_password`) and checks it without
//! Argon2id, so a phone that syncs every few minutes costs one hash. A
//! password reaches only `/dav/` ([`super::dav`]); administrators may list
//! and revoke them, never make them. A person who leaves the installation
//! takes theirs with them; none is ever in the home's package.
//!
//! Limits: [`MAX_PER_PERSON`] a person, a login name of at most
//! [`MAX_LOGIN`] characters, a device's name of at most [`MAX_DEVICE`].
//! When one was last used is written at most every [`USED_EVERY`].

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use homesm_base::time::{MINUTE, format_rfc3339, now_ms};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body};
use crate::core::{Core, lock};

/// The kind of a request signed in with an app password.
pub const KIND: &str = "calendar_password";
/// App passwords a person has at most.
pub const MAX_PER_PERSON: usize = 10;
/// Characters of a login name.
pub const MAX_LOGIN: usize = 48;
/// Characters of the device's name as the person wrote it.
pub const MAX_DEVICE: usize = 40;
/// How often a password's `used` is written.
pub const USED_EVERY: i64 = 10 * MINUTE;
/// Characters of a secret, before its dashes (5 bits each: 140 bits).
const SECRET_CHARS: usize = 28;

/// One app password, as the core holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Password {
    pub id: String,
    pub person: String,
    pub login: String,
    pub device: String,
    /// The SHA-256 of the secret, in hex.
    pub hash: String,
    pub made: i64,
    pub used: Option<i64>,
}

impl Password {
    pub fn json(&self) -> Json {
        let mut v = json!({
            "id": self.id, "login": self.login, "device": self.device,
            "made": format_rfc3339(self.made),
        });
        if let Some(u) = self.used {
            v["used"] = json!(format_rfc3339(u));
        }
        v
    }
}

/// A secret as it is typed: its dashes, spaces and capitals do not count.
pub fn normal(secret: &str) -> String {
    secret
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// A new secret, in groups of four for typing (`k3m9-q2rt-…`).
fn new_secret() -> String {
    let raw = homesm_base::ids::random(SECRET_CHARS);
    raw.as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join("-")
}

/// A name as a login name's part: small Latin letters and digits, a
/// letter with an accent as the one without it, a Greek or Cyrillic letter
/// written in Latin ones where it has a usual form, anything else a dash.
pub fn slug(s: &str, max: usize) -> String {
    let mut out = String::new();
    for c in homesm_rules::fold(s).chars() {
        let latin: &str = match c {
            'a'..='z' | '0'..='9' => {
                out.push(c);
                continue;
            }
            'ß' => "ss",
            'æ' => "ae",
            'œ' => "oe",
            'α' | 'ά' => "a",
            'β' | 'в' => "v",
            'γ' => "g",
            'δ' => "d",
            'ε' | 'έ' => "e",
            'ζ' => "z",
            'η' | 'ή' | 'ι' | 'ί' | 'ϊ' | 'ΐ' => "i",
            'θ' => "th",
            'κ' => "k",
            'λ' => "l",
            'μ' => "m",
            'ν' => "n",
            'ξ' => "x",
            'ο' | 'ό' | 'ω' | 'ώ' => "o",
            'π' => "p",
            'ρ' => "r",
            'σ' | 'ς' => "s",
            'τ' => "t",
            'υ' | 'ύ' | 'ϋ' | 'ΰ' => "y",
            'φ' => "f",
            'χ' => "ch",
            'ψ' => "ps",
            'а' | 'ъ' => "a",
            'б' => "b",
            'г' => "h",
            'ґ' => "g",
            'д' => "d",
            'е' | 'э' => "e",
            'є' => "ye",
            'ё' => "yo",
            'ж' => "zh",
            'з' => "z",
            'и' | 'ы' => "y",
            'і' => "i",
            'ї' => "yi",
            'й' => "y",
            'к' => "k",
            'л' => "l",
            'м' => "m",
            'н' => "n",
            'о' => "o",
            'п' => "p",
            'р' => "r",
            'с' => "s",
            'т' => "t",
            'у' => "u",
            'ф' => "f",
            'х' => "kh",
            'ц' => "ts",
            'ч' => "ch",
            'ш' => "sh",
            'щ' => "shch",
            'ю' => "yu",
            'я' => "ya",
            'ь' | '\'' | '’' => "",
            _ => "-",
        };
        out.push_str(latin);
    }
    let mut clean = String::new();
    for c in out.chars() {
        if c == '-' && (clean.is_empty() || clean.ends_with('-')) {
            continue;
        }
        clean.push(c);
    }
    let mut cut: String = clean.trim_end_matches('-').chars().take(max).collect();
    while cut.ends_with('-') {
        cut.pop();
    }
    cut
}

/// The login name of a new password: the person's and the device's names,
/// a number added to one that is taken (`amy-ipad-2`).
pub fn login_for(person: &str, device: &str, taken: &dyn Fn(&str) -> bool) -> String {
    let mut a = slug(person, 20);
    if a.is_empty() {
        a = "person".into();
    }
    let mut b = slug(device, 20);
    if b.is_empty() {
        b = "device".into();
    }
    let base = format!("{a}-{b}");
    if !taken(&base) {
        return base;
    }
    (2..10_000)
        .map(|n| format!("{base}-{n}"))
        .find(|l| !taken(l))
        .unwrap_or_else(|| format!("{base}-{}", homesm_base::ids::random(6)))
}

/// The passwords kept in `secrets.db`, read at start.
pub(crate) fn load(conn: &rusqlite::Connection) -> Result<Vec<Password>, String> {
    let mut st = conn
        .prepare("SELECT id, person, login, device, hash, made, used FROM calendar_password")
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([], |r| {
            Ok(Password {
                id: r.get(0)?,
                person: r.get(1)?,
                login: r.get(2)?,
                device: r.get(3)?,
                hash: r.get(4)?,
                made: r.get(5)?,
                used: r.get(6)?,
            })
        })
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    Ok(rows)
}

/// Every password of a person goes (they left the installation).
pub async fn revoke_all(core: &Arc<Core>, person: &str) {
    let ids: Vec<String> = lock(&core.calendars)
        .passwords
        .values()
        .filter(|p| p.person == person)
        .map(|p| p.id.clone())
        .collect();
    for id in ids {
        let _ = revoke(core, person, &id).await;
    }
}

async fn revoke(core: &Arc<Core>, person: &str, id: &str) -> Result<(), ApiError> {
    let (p2, id2) = (person.to_owned(), id.to_owned());
    let n = core
        .db
        .call(move |dbs| {
            dbs.secrets
                .execute(
                    "DELETE FROM calendar_password WHERE id = ?1 AND person = ?2",
                    params![id2, p2],
                )
                .map_err(|e| e.to_string())
        })
        .await?;
    if n == 0 {
        return Err(ApiError::not_found("app password"));
    }
    lock(&core.calendars)
        .passwords
        .retain(|_, p| !(p.id == id && p.person == person));
    Ok(())
}

/// A password's use, written at most every [`USED_EVERY`].
pub(crate) fn used(core: &Core, login: &str, now: i64) {
    let stale = {
        let mut c = lock(&core.calendars);
        let Some(p) = c.passwords.get_mut(login) else {
            return;
        };
        let stale = p.used.is_none_or(|u| now - u >= USED_EVERY);
        if stale {
            p.used = Some(now);
        }
        stale.then(|| p.id.clone())
    };
    if let Some(id) = stale {
        core.db.post(move |dbs| {
            let _ = dbs.secrets.execute(
                "UPDATE calendar_password SET used = ?2 WHERE id = ?1",
                params![id, now],
            );
        });
    }
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/people/{id}/calendar-passwords", get(list).post(make))
        .route("/people/{id}/calendar-passwords/{password}", delete(remove))
        .route(
            "/people/{id}/calendar-passwords/{password}/profile.mobileconfig",
            get(profile),
        )
        .route("/calendar/dav", get(dav_address))
}

/// The person themselves, or an administrator; the person must exist.
fn person_or_admin(core: &Core, p: &crate::api::Principal, id: &str) -> Result<(), ApiError> {
    if !lock(&core.model).people.contains_key(id) {
        return Err(ApiError::not_found("person"));
    }
    if p.person != id && !p.is_admin() {
        return Err(ApiError::forbidden(
            "only the person, or an administrator, sees their app passwords",
        ));
    }
    Ok(())
}

fn of_person(core: &Core, id: &str) -> Vec<Password> {
    let mut list: Vec<Password> = lock(&core.calendars)
        .passwords
        .values()
        .filter(|p| p.person == id)
        .cloned()
        .collect();
    list.sort_by(|a, b| (a.made, &a.id).cmp(&(b.made, &b.id)));
    list
}

async fn list(State(core): State<Arc<Core>>, Auth(p): Auth, Path(id): Path<String>) -> Response {
    if let Err(e) = person_or_admin(&core, &p, &id) {
        return e.into_response();
    }
    let v: Vec<Json> = of_person(&core, &id).iter().map(Password::json).collect();
    axum::Json(Json::Array(v)).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MakeIn {
    device: String,
}

async fn make(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<MakeIn>,
) -> Result<Response, ApiError> {
    crate::api::need_session(&p)?;
    // Only the person, for themselves: an administrator revokes, never makes.
    if p.person != id {
        return Err(ApiError::forbidden(
            "an app password is made only by its person, for themselves",
        ));
    }
    let name = {
        let m = lock(&core.model);
        let person = m.people.get(&id).ok_or_else(|| ApiError::not_found("person"))?;
        if person.user.is_none() {
            return Err(ApiError::forbidden(
                "a person without a sign-in has no app password",
            ));
        }
        person.name.clone()
    };
    let device = b.device.trim().to_owned();
    if device.is_empty() || device.chars().count() > MAX_DEVICE || device.contains(['\n', '\r']) {
        return Err(ApiError::invalid("/device", "1 to 40 characters on one line"));
    }
    if of_person(&core, &id).len() >= MAX_PER_PERSON {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "limit_reached",
            "at most 10 app passwords a person",
        ));
    }
    let now = now_ms();
    let secret = new_secret();
    let rec = {
        let c = lock(&core.calendars);
        let login = login_for(&name, &device, &|l| c.passwords.contains_key(l));
        Password {
            id: homesm_base::ids::new("ap_"),
            person: id.clone(),
            login,
            device,
            hash: crate::access::hash_secret(&normal(&secret)),
            made: now,
            used: None,
        }
    };
    let r = rec.clone();
    core.db
        .call(move |dbs| {
            dbs.secrets
                .execute(
                    "INSERT INTO calendar_password (id, person, login, device, hash, made) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![r.id, r.person, r.login, r.device, r.hash, r.made],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    lock(&core.calendars)
        .passwords
        .insert(rec.login.clone(), rec.clone());
    core.activity(
        "calendar_password_made",
        None,
        None,
        None,
        None,
        Some(&json!({ "id": rec.id, "login": rec.login })),
        None,
        Some(&p.cause()),
        Some(format!("app password made for {}", rec.login)),
    );
    let mut v = rec.json();
    v["secret"] = json!(secret);
    Ok((StatusCode::CREATED, axum::Json(v)).into_response())
}

async fn remove(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path((id, password)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    person_or_admin(&core, &p, &id)?;
    let login = of_person(&core, &id)
        .into_iter()
        .find(|x| x.id == password)
        .map(|x| x.login)
        .ok_or_else(|| ApiError::not_found("app password"))?;
    revoke(&core, &id, &password).await?;
    core.activity(
        "calendar_password_revoked",
        None,
        None,
        None,
        None,
        Some(&json!({ "id": password, "login": login })),
        None,
        Some(&p.cause()),
        Some(format!("app password revoked: {login}")),
    );
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Text for the XML of a property list.
fn plist_text(s: &str) -> String {
    crate::calendars::dav::xml_text(s)
}

/// The host and port a request reached the home at, as `Host` names it.
fn host_of(headers: &HeaderMap) -> Option<(String, Option<u16>)> {
    let h = headers.get(header::HOST)?.to_str().ok()?.trim();
    if h.is_empty() || h.len() > 255 || h.contains(['/', ' ', '@']) {
        return None;
    }
    // [::1]:8080, host:8080, host
    if let Some(rest) = h.strip_prefix('[') {
        let (addr, after) = rest.split_once(']')?;
        let port = after.strip_prefix(':').and_then(|p| p.parse().ok());
        return Some((addr.to_owned(), port));
    }
    match h.rsplit_once(':') {
        Some((a, p)) if !a.contains(':') => Some((a.to_owned(), p.parse().ok())),
        _ => Some((h.to_owned(), None)),
    }
}

/// The home's Remote Link name, while it is linked (`name.myhome-sm.com`).
fn linked_host(core: &Core) -> Option<String> {
    let s = core.remote_link.get().map(homesm_remote_link::Link::status)?;
    if !s.linked {
        return None;
    }
    let a = s.address?;
    let h = a
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or_default()
        .to_owned();
    (!h.is_empty()).then_some(h)
}

/// Where a request reached the home: the Remote Link name over HTTPS while
/// the home is linked, else the request's own host and port, and whether
/// it came over HTTPS (`X-Forwarded-Proto`).
fn server_of(core: &Core, headers: &HeaderMap) -> Result<(String, Option<u16>, bool, bool), ApiError> {
    if let Some(h) = linked_host(core) {
        return Ok((h, None, true, true));
    }
    let (h, port) = host_of(headers).ok_or_else(|| ApiError::bad_request("no Host header"))?;
    let ssl = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("https"));
    Ok((h, port, ssl, false))
}

/// The CalDAV address the configuration profile names, for DAVx5,
/// Thunderbird and the QR code of Settings › People: any signed-in person.
async fn dav_address(
    State(core): State<Arc<Core>>,
    Auth(_p): Auth,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (host, port, ssl, remote) = server_of(&core, &headers)?;
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host
    };
    let port = port.map_or_else(String::new, |n| format!(":{n}"));
    let url = format!("{}://{host}{port}/dav/", if ssl { "https" } else { "http" });
    Ok(axum::Json(json!({ "url": url, "remote": remote })).into_response())
}

/// An iPhone's or a Mac's configuration profile: the CalDAV account with
/// the server and the login name; the device asks for the password. The
/// server is the home's Remote Link name when it has one (over HTTPS),
/// else the address the request reached the home at.
async fn profile(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path((id, password)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    person_or_admin(&core, &p, &id)?;
    let pw = of_person(&core, &id)
        .into_iter()
        .find(|x| x.id == password)
        .ok_or_else(|| ApiError::not_found("app password"))?;
    let (host, port, ssl, _) = server_of(&core, &headers)?;
    let home_name = lock(&core.model)
        .places
        .get(&p.home)
        .map(|h| h.name.clone())
        .unwrap_or_else(|| "HomeSM".into());
    let uuid = |seed: &str| {
        use sha2::{Digest, Sha256};
        let d = Sha256::digest(seed.as_bytes());
        let h: String = d.iter().take(16).map(|b| format!("{b:02X}")).collect();
        format!(
            "{}-{}-{}-{}-{}",
            &h[0..8],
            &h[8..12],
            &h[12..16],
            &h[16..20],
            &h[20..32]
        )
    };
    let port_line = port.map_or_else(String::new, |n| {
        format!("\n\t\t\t<key>CalDAVPort</key>\n\t\t\t<integer>{n}</integer>")
    });
    let principal = format!("/dav/principals/{}/", homesm_dav::encode_segment(&pw.login));
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">
<plist version=\"1.0\">
<dict>
\t<key>PayloadContent</key>
\t<array>
\t\t<dict>
\t\t\t<key>CalDAVAccountDescription</key>
\t\t\t<string>{desc}</string>
\t\t\t<key>CalDAVHostName</key>
\t\t\t<string>{host}</string>{port_line}
\t\t\t<key>CalDAVPrincipalURL</key>
\t\t\t<string>{principal}</string>
\t\t\t<key>CalDAVUseSSL</key>
\t\t\t<{ssl}/>
\t\t\t<key>CalDAVUsername</key>
\t\t\t<string>{login}</string>
\t\t\t<key>PayloadDescription</key>
\t\t\t<string>{desc}</string>
\t\t\t<key>PayloadDisplayName</key>
\t\t\t<string>{desc}</string>
\t\t\t<key>PayloadIdentifier</key>
\t\t\t<string>com.home-sm.caldav.{pid}</string>
\t\t\t<key>PayloadType</key>
\t\t\t<string>com.apple.caldav.account</string>
\t\t\t<key>PayloadUUID</key>
\t\t\t<string>{uuid_a}</string>
\t\t\t<key>PayloadVersion</key>
\t\t\t<integer>1</integer>
\t\t</dict>
\t</array>
\t<key>PayloadDisplayName</key>
\t<string>{desc}</string>
\t<key>PayloadIdentifier</key>
\t<string>com.home-sm.profile.{pid}</string>
\t<key>PayloadRemovalDisallowed</key>
\t<false/>
\t<key>PayloadType</key>
\t<string>Configuration</string>
\t<key>PayloadUUID</key>
\t<string>{uuid_b}</string>
\t<key>PayloadVersion</key>
\t<integer>1</integer>
</dict>
</plist>
",
        desc = plist_text(&format!("{home_name} (HomeSM)")),
        host = plist_text(&host),
        principal = plist_text(&principal),
        ssl = if ssl { "true" } else { "false" },
        login = plist_text(&pw.login),
        pid = pw.id,
        uuid_a = uuid(&format!("{}:account", pw.id)),
        uuid_b = uuid(&format!("{}:profile", pw.id)),
    );
    let file = format!("attachment; filename=\"{}.mobileconfig\"", pw.login);
    Ok((
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                "application/x-apple-aspen-config".to_owned(),
            ),
            (header::CONTENT_DISPOSITION, file),
        ],
        body,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logins_are_made_from_names_and_kept_unique() {
        assert_eq!(slug("Amy", 20), "amy");
        assert_eq!(slug("Amy's iPad", 20), "amys-ipad");
        assert_eq!(slug("Jürgen Groß", 20), "jurgen-gross");
        assert_eq!(slug("Žofie Čapková", 20), "zofie-capkova");
        assert_eq!(slug("Анна", 20), "anna");
        assert_eq!(slug("Ελένη", 20), "eleni");
        assert_eq!(slug("  --  ", 20), "");
        let taken = |l: &str| l == "amy-ipad" || l == "amy-ipad-2";
        assert_eq!(login_for("Amy", "iPad", &taken), "amy-ipad-3");
        assert_eq!(login_for("Amy", "iPhone", &taken), "amy-iphone");
        assert_eq!(login_for("李", "😀", &|_| false), "person-device");
        assert!(login_for(&"x".repeat(80), &"y".repeat(80), &|_| false).len() <= MAX_LOGIN);
    }

    #[test]
    fn a_secret_is_typed_without_its_dashes() {
        let s = new_secret();
        assert_eq!(normal(&s).len(), SECRET_CHARS);
        assert!(s.len() >= 26 && s.len() <= 64, "{s}");
        assert_eq!(normal(&s.to_uppercase().replace('-', " ")), normal(&s));
    }
}
