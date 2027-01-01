//! Any CalDAV server (Nextcloud, Fastmail, Synology, mailbox.org,
//! Radicale…) and iCloud, which is one (`caldav.icloud.com`, an
//! app-specific password).
//!
//! - **Finding the calendars** (RFC 6764, RFC 4791): the address given, or
//!   `/.well-known/caldav` on its host; the principal; its calendar home;
//!   the home's calendars that hold events.
//! - **Reading.** `getctag` and `sync-token` first: an unchanged calendar
//!   costs that one request. The first read (and one after the server let
//!   its token go) is a `calendar-query` from the window's start on, with no
//!   end, so that a calendar's history is never listed and what lies ahead
//!   of the window is kept; then `sync-collection` from the token read
//!   before it. A server without `sync-collection` is read by a
//!   `calendar-query` over the window each time, its ETags compared.
//!   Changed objects are fetched with `calendar-multiget` in batches of
//!   [`MULTIGET`].
//! - **Writing.** `PUT` with `If-None-Match: *` for a new object or
//!   `If-Match` for one there, `DELETE` with `If-Match`; a refusal that
//!   says the object changed or is there (400, 409, 412) reads it again.

use base64::Engine;
use homesm_dav::client::{self, MultiStatus};
use homesm_dav::ns::{CALDAV, CS, DAV, ICAL};
use homesm_modkit::https::{Client, Method, Request, Response};
use homesm_oauth::Secret;

/// The largest multistatus read (a home's calendars, a window's ETags, a
/// batch of objects).
pub const BODY_LIMIT: usize = 4 * 1024 * 1024;
/// Objects fetched in one multiget.
pub const MULTIGET: usize = 50;
/// Redirects followed while finding the calendars.
const MAX_HOPS: usize = 4;
/// Calendars of a home listed to choose from.
const MAX_LISTED: usize = 50;

/// How to reach an account: its user name and password.
#[derive(Clone)]
pub struct Auth {
    pub user: String,
    pub password: Secret,
}

impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Auth")
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

impl Auth {
    fn header(&self) -> String {
        let b = base64::engine::general_purpose::STANDARD.encode(format!(
            "{}:{}",
            self.user,
            self.password.expose()
        ));
        format!("Basic {b}")
    }
}

/// Why a request to the server failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fail {
    /// The user name or password was refused: sign in again.
    SignIn,
    /// The server could not be reached, or answered with an error; the
    /// text says which.
    Unreachable(String),
    /// The server said to wait until then (milliseconds since 1970).
    Throttled(i64),
    /// The calendar is not there any more.
    Gone,
}

fn method(name: &str) -> Method {
    Method::from_bytes(name.as_bytes()).unwrap_or(Method::GET)
}

fn origin_of(url: &str) -> String {
    match url.find("://") {
        Some(i) => match url[i + 3..].find('/') {
            Some(j) => url[..i + 3 + j].to_owned(),
            None => url.to_owned(),
        },
        None => url.to_owned(),
    }
}

/// An href as the server wrote it made a whole address on its host, its
/// path in one spelling ([`canonical`]).
pub fn absolute(base: &str, href: &str) -> String {
    let whole = if href.contains("://") {
        href.to_owned()
    } else if href.starts_with('/') {
        format!("{}{href}", origin_of(base))
    } else {
        format!("{}/{href}", base.trim_end_matches('/'))
    };
    canonical(&whole)
}

/// An address with its path's segments percent-encoded one way, as
/// [`new_href`] writes them: a server that answers an object's href as
/// `a%40b.ics` names the object written as `a@b.ics`, and the store keeps
/// one object for it, not two.
pub fn canonical(url: &str) -> String {
    let (origin, path) = match url.find("://") {
        Some(i) => match url[i + 3..].find('/') {
            Some(j) => url.split_at(i + 3 + j),
            None => return url.to_owned(),
        },
        None => ("", url),
    };
    let (path, query) = match path.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path, None),
    };
    let segments: Vec<String> = path
        .split('/')
        .map(|seg| homesm_dav::encode_segment(&homesm_dav::href_path(seg)))
        .collect();
    let mut out = format!("{origin}{}", segments.join("/"));
    if let Some(q) = query {
        out.push('?');
        out.push_str(q);
    }
    out
}

async fn send(http: &Client, auth: &Auth, req: Request) -> Result<Response, Fail> {
    let now = homesm_base::time::now_ms();
    let r = http
        .send(&req.header("Authorization", auth.header()))
        .await
        .map_err(Fail::Unreachable)?;
    match r.status {
        401 => Err(Fail::SignIn),
        429 | 503 => Err(Fail::Throttled(r.retry_after_ms(now).unwrap_or(now + 5 * 60_000))),
        _ => Ok(r),
    }
}

async fn dav(
    http: &Client,
    auth: &Auth,
    verb: &str,
    url: &str,
    depth: &str,
    body: Vec<u8>,
) -> Result<Response, Fail> {
    let req = Request::new(method(verb), url, BODY_LIMIT)
        .header("Depth", depth)
        .body("application/xml; charset=utf-8", body)
        .accept("application/xml");
    send(http, auth, req).await
}

fn multistatus(r: &Response) -> Result<MultiStatus, Fail> {
    if r.status != 207 {
        return Err(if r.status == 404 {
            Fail::Gone
        } else {
            Fail::Unreachable(format!("the server answered {}", r.status))
        });
    }
    client::read_multistatus(&r.body).map_err(Fail::Unreachable)
}

/// A calendar found in the account's home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub href: String,
    pub name: String,
    pub writable: bool,
    pub colour: Option<String>,
}

/// What finding the calendars found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub home: String,
    /// The account's own calendar addresses (`calendar-user-address-set`).
    pub own: Vec<String>,
    pub calendars: Vec<Listed>,
}

/// Finds the account's calendars from the address a person gave.
pub async fn discover(http: &Client, auth: &Auth, address: &str) -> Result<Found, Fail> {
    let address = address.trim().trim_end_matches('/').to_owned() + "/";
    let mut candidates = vec![address.clone()];
    let origin = origin_of(&address);
    if origin.len() + 1 >= address.len() {
        candidates.insert(0, format!("{origin}/.well-known/caldav"));
    } else {
        candidates.push(format!("{origin}/.well-known/caldav"));
    }
    let find = client::propfind(&[
        (DAV, "current-user-principal"),
        (CALDAV, "calendar-home-set"),
        (CALDAV, "calendar-user-address-set"),
        (DAV, "resourcetype"),
    ]);
    let mut principal: Option<(String, MultiStatus)> = None;
    'outer: for start in candidates {
        let mut url = start;
        for _ in 0..MAX_HOPS {
            let r = dav(http, auth, "PROPFIND", &url, "0", find.clone()).await?;
            if matches!(r.status, 301 | 302 | 303 | 307 | 308) {
                match r.header("location") {
                    Some(l) => {
                        url = absolute(&url, l);
                        continue;
                    }
                    None => break,
                }
            }
            if r.status == 207 {
                principal = Some((url, client::read_multistatus(&r.body).map_err(Fail::Unreachable)?));
                break 'outer;
            }
            break;
        }
    }
    let (at, ms) =
        principal.ok_or_else(|| Fail::Unreachable("no CalDAV server answered at that address".into()))?;
    let first = ms.responses.first().cloned().unwrap_or_default();
    let mut home = first.href_in(CALDAV, "calendar-home-set");
    let mut own: Vec<String> = Vec::new();
    let collect_own = |r: &client::Response, own: &mut Vec<String>| {
        if let Some(p) = r.prop(CALDAV, "calendar-user-address-set") {
            for h in p.all(DAV, "href") {
                own.push(h.trimmed().to_ascii_lowercase());
            }
        }
    };
    collect_own(&first, &mut own);
    if home.is_none() {
        let p = first
            .href_in(DAV, "current-user-principal")
            .ok_or_else(|| Fail::Unreachable("the server named no principal".into()))?;
        let p = absolute(&at, &p);
        let r = dav(http, auth, "PROPFIND", &p, "0", find.clone()).await?;
        let ms = multistatus(&r)?;
        let pr = ms.responses.first().cloned().unwrap_or_default();
        collect_own(&pr, &mut own);
        home = pr.href_in(CALDAV, "calendar-home-set");
    }
    let home = absolute(
        &at,
        &home.ok_or_else(|| Fail::Unreachable("the server named no calendar home".into()))?,
    );
    let r = dav(
        http,
        auth,
        "PROPFIND",
        &home,
        "1",
        client::propfind(client::CALENDARS),
    )
    .await?;
    let ms = multistatus(&r)?;
    let calendars = ms
        .responses
        .iter()
        .filter(|x| x.is_a(CALDAV, "calendar") && x.holds_events())
        .take(MAX_LISTED)
        .map(|x| Listed {
            href: absolute(&home, &x.href),
            name: x
                .text(DAV, "displayname")
                .map(|n| n.chars().take(60).collect())
                .unwrap_or_else(|| "Calendar".into()),
            writable: x.may_write(),
            colour: x.text(ICAL, "calendar-color").map(str::to_owned),
        })
        .collect();
    Ok(Found { home, own, calendars })
}

/// One remote object: its href, ETag and iCalendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Got {
    pub href: String,
    pub etag: Option<String>,
    pub ics: Option<String>,
}

/// What a read found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Read {
    /// The calendar did not change since its markers.
    pub unchanged: bool,
    /// A first read, or one after the token was let go: it is no change of
    /// the calendar. `got` and `removed` are the whole difference from what
    /// was kept.
    pub full: bool,
    pub got: Vec<Got>,
    pub removed: Vec<String>,
    pub token: Option<String>,
    pub ctag: Option<String>,
    /// The stretch a `calendar-query` listed: an object kept and not listed
    /// may only have left it.
    pub window: Option<(i64, i64)>,
}

/// The token kept for a server that gives a `sync-token` but refuses
/// `sync-collection`: it is read by a `calendar-query` each time.
pub const NO_SYNC: &str = "-";

/// Fetches the objects at `hrefs`, in batches.
pub async fn fetch(http: &Client, auth: &Auth, calendar: &str, hrefs: &[String]) -> Result<Vec<Got>, Fail> {
    let mut out = Vec::new();
    for batch in hrefs.chunks(MULTIGET) {
        let r = dav(http, auth, "REPORT", calendar, "1", client::multiget(batch)).await?;
        let ms = multistatus(&r)?;
        for x in ms.responses {
            if x.status.is_some_and(|s| s == 404) {
                continue;
            }
            out.push(Got {
                href: absolute(calendar, &x.href),
                etag: x.text(DAV, "getetag").map(str::to_owned),
                ics: x.text(CALDAV, "calendar-data").map(str::to_owned),
            });
        }
    }
    Ok(out)
}

/// Reads a calendar against what is kept (`known`: href and ETag),
/// `token` and `ctag` from the last read, the window (35 days back to 13
/// months ahead) for a query.
pub async fn read(
    http: &Client,
    auth: &Auth,
    calendar: &str,
    token: Option<&str>,
    ctag: Option<&str>,
    known: &[(String, Option<String>)],
    window: (i64, i64),
) -> Result<Read, Fail> {
    let r = dav(
        http,
        auth,
        "PROPFIND",
        calendar,
        "0",
        client::propfind(client::TAGS),
    )
    .await?;
    let ms = multistatus(&r)?;
    let me = ms.responses.first().cloned().unwrap_or_default();
    let new_ctag = me.text(CS, "getctag").map(str::to_owned);
    let new_token = me.text(DAV, "sync-token").map(str::to_owned);
    let no_sync = token == Some(NO_SYNC);
    if new_ctag.is_some()
        && new_ctag.as_deref() == ctag
        && (new_token.is_none() || no_sync || new_token.as_deref() == token)
    {
        return Ok(Read {
            unchanged: true,
            token: token.map(str::to_owned),
            ctag: new_ctag,
            ..Read::default()
        });
    }
    let windowed = (window.0, Some(window.1));
    if let (Some(new), Some(old)) = (&new_token, token.filter(|_| !no_sync)) {
        let r = dav(http, auth, "REPORT", calendar, "1", client::sync_collection(old)).await?;
        let invalid =
            (r.status == 403 || r.status == 409) && client::error_names(&r.body, DAV, "valid-sync-token");
        if r.status == 207 {
            let ms = client::read_multistatus(&r.body).map_err(Fail::Unreachable)?;
            let mut removed = Vec::new();
            let mut changed = Vec::new();
            for x in &ms.responses {
                let href = absolute(calendar, &x.href);
                if href.trim_end_matches('/') == calendar.trim_end_matches('/') {
                    continue;
                }
                if x.status == Some(404) {
                    removed.push(href);
                } else {
                    let etag = x.text(DAV, "getetag").map(str::to_owned);
                    let same = known.iter().any(|(h, e)| *h == href && e.is_some() && *e == etag);
                    if !same {
                        changed.push(href);
                    }
                }
            }
            let got = fetch(http, auth, calendar, &changed).await?;
            return Ok(Read {
                got,
                removed,
                token: ms.sync_token.or(Some(new.clone())),
                ctag: new_ctag,
                ..Read::default()
            });
        }
        if invalid {
            // The server let the token go: read as at first.
            let first = (window.0, None);
            return listed(http, auth, calendar, known, first, new_token, new_ctag).await;
        }
        if !matches!(r.status, 400 | 403 | 405 | 501) {
            return Err(Fail::Unreachable(format!(
                "the server answered {} to a sync",
                r.status
            )));
        }
        // It gives a token but refuses to sync with it: read by queries.
        let mut read = listed(http, auth, calendar, known, windowed, None, new_ctag).await?;
        read.token = Some(NO_SYNC.into());
        return Ok(read);
    }
    if new_token.is_some() && token.is_none() {
        // The first read: from the window's start on; then syncs from the
        // token read before it.
        let first = (window.0, None);
        return listed(http, auth, calendar, known, first, new_token, new_ctag).await;
    }
    // No collection sync: the window's ETags, compared.
    let mut read = listed(http, auth, calendar, known, windowed, None, new_ctag).await?;
    if no_sync {
        read.token = Some(NO_SYNC.into());
    }
    Ok(read)
}

/// A `calendar-query` from `from` to `to`, compared with what is kept:
/// what is new or changed is fetched, and what is kept and not listed is
/// removed. With no end it is a first read, no change of the calendar;
/// with one, an object not listed may only have left the window.
async fn listed(
    http: &Client,
    auth: &Auth,
    calendar: &str,
    known: &[(String, Option<String>)],
    (from, to): (i64, Option<i64>),
    token: Option<String>,
    ctag: Option<String>,
) -> Result<Read, Fail> {
    let body = match to {
        Some(to) => client::calendar_query(from, to, false),
        None => client::calendar_query_from(from, false),
    };
    let r = dav(http, auth, "REPORT", calendar, "1", body).await?;
    let ms = multistatus(&r)?;
    let mut listed = std::collections::HashSet::new();
    let mut changed = Vec::new();
    for x in &ms.responses {
        let href = absolute(calendar, &x.href);
        if href.trim_end_matches('/') == calendar.trim_end_matches('/') {
            continue;
        }
        let etag = x.text(DAV, "getetag").map(str::to_owned);
        if !known.iter().any(|(h, e)| *h == href && e.is_some() && *e == etag) {
            changed.push(href.clone());
        }
        listed.insert(href);
    }
    let removed = known
        .iter()
        .filter(|(h, _)| !listed.contains(h))
        .map(|(h, _)| h.clone())
        .collect();
    let got = fetch(http, auth, calendar, &changed).await?;
    Ok(Read {
        unchanged: false,
        full: to.is_none(),
        got,
        removed,
        token,
        ctag,
        window: to.map(|t| (from, t)),
    })
}

/// Reads one object now, for a write's read-modify-write.
pub async fn get(http: &Client, auth: &Auth, href: &str) -> Result<Option<Got>, Fail> {
    let r = send(
        http,
        auth,
        Request::get(href, crate::ics::MAX_OBJECT).accept("text/calendar"),
    )
    .await?;
    match r.status {
        200 => Ok(Some(Got {
            href: href.to_owned(),
            etag: r.header("etag").map(str::to_owned),
            ics: Some(String::from_utf8_lossy(&r.body).into_owned()),
        })),
        404 | 410 => Ok(None),
        s => Err(Fail::Unreachable(format!("the server answered {s}"))),
    }
}

/// How a write ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Put {
    /// Written; the server's new ETag when it gave one.
    Done(Option<String>),
    /// The object changed or is there: read it again and merge.
    Changed,
    /// Refused for good; the text says why.
    Refused(String),
}

/// Writes an object: new (`etag` none, `If-None-Match: *`) or over the one
/// with that ETag.
pub async fn put(http: &Client, auth: &Auth, href: &str, ics: &str, etag: Option<&str>) -> Result<Put, Fail> {
    let mut req = Request::put(href, 64 * 1024)
        .body("text/calendar; charset=utf-8", ics.as_bytes().to_vec())
        .accept("*/*");
    req = match etag {
        Some(e) => req.header("If-Match", e),
        None => req.header("If-None-Match", "*"),
    };
    let r = send(http, auth, req).await?;
    Ok(match r.status {
        200 | 201 | 204 => Put::Done(r.header("etag").map(str::to_owned)),
        400 | 409 | 412 => Put::Changed,
        403 | 405 | 507 => Put::Refused(format!("the server refused the write ({})", r.status)),
        s => return Err(Fail::Unreachable(format!("the server answered {s}"))),
    })
}

pub async fn delete(http: &Client, auth: &Auth, href: &str, etag: Option<&str>) -> Result<Put, Fail> {
    let mut req = Request::new(Method::DELETE, href, 64 * 1024).accept("*/*");
    if let Some(e) = etag {
        req = req.header("If-Match", e);
    }
    let r = send(http, auth, req).await?;
    Ok(match r.status {
        200 | 204 | 404 | 410 => Put::Done(None),
        412 => Put::Changed,
        403 | 405 => Put::Refused(format!("the server refused the removal ({})", r.status)),
        s => return Err(Fail::Unreachable(format!("the server answered {s}"))),
    })
}

/// The href of a new object in a calendar.
pub fn new_href(calendar: &str, uid: &str) -> String {
    format!(
        "{}/{}.ics",
        calendar.trim_end_matches('/'),
        homesm_dav::encode_segment(uid)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hrefs_become_addresses_on_their_host() {
        assert_eq!(
            absolute("https://h.example/dav/amy/", "/dav/amy/f/"),
            "https://h.example/dav/amy/f/"
        );
        assert_eq!(
            absolute("https://h.example/dav/amy/", "f/"),
            "https://h.example/dav/amy/f/"
        );
        assert_eq!(
            absolute("https://h.example/x", "https://p01.example/y"),
            "https://p01.example/y"
        );
        assert_eq!(
            new_href("https://h/c/", "a b@homesm"),
            "https://h/c/a%20b@homesm.ics"
        );
        // A server that spells an href its own way names the same object.
        assert_eq!(
            absolute("https://h/c/", "/c/a%20b%40homesm.ics"),
            new_href("https://h/c/", "a b@homesm")
        );
        assert_eq!(absolute("https://h/c/", "/c/x%2Fy.ics"), "https://h/c/x%2Fy.ics");
    }
}
