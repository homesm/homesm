//! The work that waits on a provider, done in tasks of their own so that
//! the module never stops answering: a calendar read, a write delivered,
//! and the tokens they need. Each gives a [`Done`] back to the module's
//! loop, which alone touches the store.

use std::collections::BTreeMap;
use std::sync::Arc;

use homesm_base::time::{DAY, now_ms};
use homesm_base::tz::TimeZone;
use homesm_modkit::https::Client;
use homesm_oauth::Secret;
use homesm_oauth::oauth::{App, TokenError, Tokens};
use serde_json::Value;

use crate::fields::{Change, Fields, When, merge};
use crate::store::{Account, Cal, Obj, Out};
use crate::{caldav, google, graph, ics, link};

/// How a task signs in to its account.
#[derive(Clone)]
#[allow(clippy::enum_variant_names)]
pub enum Auth {
    /// Google or Microsoft: the app, the refresh token and an access token
    /// still good, if any.
    OAuth {
        app: Box<App>,
        refresh: Option<Secret>,
        access: Option<Tokens>,
    },
    Password(caldav::Auth),
    Link(Secret),
}

/// Why a read or a write did not get through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fail {
    /// The account refused its sign-in: sign in again.
    SignIn(String),
    /// Not reachable, or a server error: try again later.
    Unreachable(String),
    /// The calendar is gone from the account.
    Gone,
}

impl From<caldav::Fail> for Fail {
    fn from(f: caldav::Fail) -> Fail {
        match f {
            caldav::Fail::SignIn => Fail::SignIn("the user name or password was refused".into()),
            caldav::Fail::Unreachable(s) => Fail::Unreachable(s),
            caldav::Fail::Throttled(_) => Fail::Unreachable("the server asked to wait".into()),
            caldav::Fail::Gone => Fail::Gone,
        }
    }
}

impl Auth {
    /// The same sign-in without the access token kept: the next request
    /// renews it.
    pub fn renewed(self) -> Auth {
        match self {
            Auth::OAuth { app, refresh, .. } => Auth::OAuth {
                app,
                refresh,
                access: None,
            },
            other => other,
        }
    }
}

/// An access token good for at least five more minutes, renewed if not.
pub async fn access(http: &Client, auth: &Auth) -> Result<(String, Option<Tokens>), Fail> {
    let Auth::OAuth { app, refresh, access } = auth else {
        return Err(Fail::SignIn("no sign-in".into()));
    };
    if let Some(t) = access
        && t.expires_at > now_ms() + 5 * 60_000
    {
        return Ok((t.access.expose().to_owned(), None));
    }
    let Some(r) = refresh else {
        return Err(Fail::SignIn("no refresh token".into()));
    };
    match app.refresh(http, r).await {
        Ok(t) => Ok((t.access.expose().to_owned(), Some(t))),
        Err(TokenError::Refused(s)) => Err(Fail::SignIn(s)),
        Err(TokenError::Failed(s)) => Err(Fail::Unreachable(s)),
    }
}

/// One object as read: the account's id of it, the key its event's id is
/// made from, its ETag and its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Got {
    pub rid: String,
    pub key: String,
    pub etag: Option<String>,
    pub body: Option<String>,
}

/// What a read found.
#[derive(Debug, Clone, Default)]
pub struct Round {
    pub unchanged: bool,
    /// A read of everything: no change of the calendar, so no events.
    pub full: bool,
    /// With `full`: `got` and `removed` are the whole difference from what
    /// was kept (CalDAV), not a list that replaces it.
    pub diff: bool,
    pub got: Vec<Got>,
    pub removed: Vec<String>,
    /// The stretch a read listed, when it lists by a window that moves with
    /// the time (Graph's view, CalDAV's query): an object kept and not
    /// listed that lies wholly outside it only left the window.
    pub window: Option<(i64, i64)>,
    pub token: Option<String>,
    pub ctag: Option<String>,
    pub etag: Option<String>,
    pub modified: Option<String>,
    pub window_from: Option<i64>,
    /// The objects the store held when the read went out, with their
    /// ETags: one the store holds otherwise now was written while the read
    /// was out, and the read does not undo it. None: no such snapshot.
    pub seen: Option<Vec<(String, Option<String>)>>,
}

/// What a read needs.
pub struct ReadJob {
    pub provider: String,
    pub auth: Auth,
    pub cal: Cal,
    pub known: Vec<(String, Option<String>)>,
    pub window: (i64, i64),
    pub google: google::Urls,
    pub graph: graph::Urls,
    pub zone: TimeZone,
}

fn status_fail(maker: &str, status: u16, body: &[u8]) -> Fail {
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let said = v
        .pointer("/error/message")
        .or_else(|| v.get("error_description"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    match status {
        401 => Fail::SignIn(format!("{maker} refused the sign-in")),
        404 | 410 => Fail::Gone,
        _ => Fail::Unreachable(format!("{maker} answered {status} {said}").trim().to_owned()),
    }
}

/// Reads one calendar; the round carries the objects the store held when
/// it went out (`seen`).
pub async fn read(http: Arc<Client>, job: ReadJob) -> (Result<Round, Fail>, Option<Tokens>) {
    let (r, t) = read_of(&http, &job).await;
    (
        r.map(|mut r| {
            r.seen = Some(job.known);
            r
        }),
        t,
    )
}

async fn read_of(http: &Client, job: &ReadJob) -> (Result<Round, Fail>, Option<Tokens>) {
    match job.provider.as_str() {
        "google" | "microsoft" => {
            // An access token kept that the provider refuses: renewed once.
            let mut auth = job.auth.clone();
            for renewed in [false, true] {
                let (a, t) = match access(http, &auth).await {
                    Ok(x) => x,
                    Err(e) => return (Err(e), None),
                };
                let r = if job.provider == "google" {
                    read_google(http, job, &a).await
                } else {
                    read_graph(http, job, &a).await
                };
                if matches!(r, Err(Fail::SignIn(_))) && !renewed && t.is_none() {
                    auth = auth.renewed();
                    continue;
                }
                return (r, t);
            }
            (Err(Fail::SignIn("refused".into())), None)
        }
        "caldav" | "icloud" => {
            let Auth::Password(auth) = &job.auth else {
                return (Err(Fail::SignIn("no password".into())), None);
            };
            let r = caldav::read(
                http,
                auth,
                &job.cal.remote,
                job.cal.token.as_deref(),
                job.cal.ctag.as_deref(),
                &job.known,
                job.window,
            )
            .await;
            (
                r.map(|r| Round {
                    unchanged: r.unchanged,
                    full: r.full,
                    got: r
                        .got
                        .into_iter()
                        .map(|g| Got {
                            key: g.href.clone(),
                            rid: g.href,
                            etag: g.etag,
                            body: g.ics,
                        })
                        .collect(),
                    removed: r.removed,
                    token: r.token,
                    ctag: r.ctag,
                    diff: true,
                    window: r.window,
                    ..Round::default()
                })
                .map_err(Fail::from),
                None,
            )
        }
        _ => {
            let Auth::Link(url) = &job.auth else {
                return (Err(Fail::SignIn("no address".into())), None);
            };
            let r = link::read(
                http,
                url.expose(),
                job.cal.etag.as_deref(),
                job.cal.modified.as_deref(),
            )
            .await;
            (
                match r {
                    Ok(link::Read::Unchanged) => Ok(Round {
                        unchanged: true,
                        ..Round::default()
                    }),
                    Ok(link::Read::Items {
                        items,
                        etag,
                        modified,
                    }) => {
                        let listed: Vec<&str> = items.iter().map(|i| i.uid.as_str()).collect();
                        let removed = job
                            .known
                            .iter()
                            .filter(|(k, _)| !listed.contains(&k.as_str()))
                            .map(|(k, _)| k.clone())
                            .collect();
                        let got = items
                            .into_iter()
                            .filter(|i| {
                                !job.known
                                    .iter()
                                    .any(|(k, e)| *k == i.uid && e.as_deref() == Some(&i.tag))
                            })
                            .map(|i| Got {
                                rid: i.uid.clone(),
                                key: i.uid,
                                etag: Some(i.tag),
                                body: Some(i.ics),
                            })
                            .collect();
                        Ok(Round {
                            got,
                            removed,
                            etag,
                            modified,
                            ..Round::default()
                        })
                    }
                    Err(e) => Err(Fail::Unreachable(e)),
                },
                None,
            )
        }
    }
}

async fn read_google(http: &Client, job: &ReadJob, access: &str) -> Result<Round, Fail> {
    let mut token = job.cal.token.clone();
    let mut round = Round::default();
    'again: loop {
        round.full = token.is_none();
        round.got.clear();
        round.removed.clear();
        let mut page: Option<String> = None;
        for _ in 0..google::MAX_PAGES {
            let req = google::page_request(
                &job.google,
                access,
                &job.cal.remote,
                token.as_deref(),
                page.as_deref(),
                job.window.0,
            );
            let r = http.send(&req).await.map_err(Fail::Unreachable)?;
            if r.status == 410 && token.is_some() {
                // The token is no longer good: a full read again.
                token = None;
                continue 'again;
            }
            if r.status != 200 {
                return Err(status_fail("Google", r.status, &r.body));
            }
            let v = r
                .json()
                .ok_or_else(|| Fail::Unreachable("Google's answer cannot be read".into()))?;
            for item in v.get("items").and_then(Value::as_array).into_iter().flatten() {
                let Some(id) = item.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let cancelled = item.get("status").and_then(Value::as_str) == Some("cancelled");
                if cancelled && item.get("recurringEventId").is_none() {
                    round.removed.push(id.to_owned());
                    continue;
                }
                if google::before_window(item, &job.zone, job.window.0) {
                    round.removed.push(id.to_owned());
                    continue;
                }
                round.got.push(Got {
                    rid: id.to_owned(),
                    key: google::event_key(item).unwrap_or_else(|| id.to_owned()),
                    etag: item.get("etag").and_then(Value::as_str).map(str::to_owned),
                    body: Some(item.to_string()),
                });
                if round.got.len() > crate::MAX_OBJECTS {
                    break;
                }
            }
            page = v.get("nextPageToken").and_then(Value::as_str).map(str::to_owned);
            if page.is_none() {
                round.token = v.get("nextSyncToken").and_then(Value::as_str).map(str::to_owned);
                round.unchanged = !round.full && round.got.is_empty() && round.removed.is_empty();
                return Ok(round);
            }
        }
        return Err(Fail::Unreachable(
            "Google gave more pages than a calendar may have".into(),
        ));
    }
}

async fn read_graph(http: &Client, job: &ReadJob, access: &str) -> Result<Round, Fail> {
    let now = now_ms();
    let renew = job
        .cal
        .window_from
        .is_none_or(|w| now - (w + crate::BACK) > graph::WINDOW_RENEW_MS);
    let mut link = if renew { None } else { job.cal.token.clone() };
    let window_from = if link.is_some() {
        job.cal.window_from
    } else {
        Some(job.window.0)
    };
    let mut round = Round {
        full: link.is_none(),
        window_from,
        ..Round::default()
    };
    let (from, to) = (window_from.unwrap_or(job.window.0), job.window.1);
    let mut delta = true;
    for _ in 0..graph::MAX_PAGES {
        let req = if delta {
            graph::delta_request(&job.graph, access, &job.cal.remote, link.as_deref(), from, to)
        } else {
            graph::view_request(&job.graph, access, &job.cal.remote, link.as_deref(), from, to)
        };
        let r = http.send(&req).await.map_err(Fail::Unreachable)?;
        let v: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
        if delta && graph::delta_refused(r.status, &v) {
            // v1.0 refuses delta here: the view, its ETags compared.
            delta = false;
            link = None;
            round.full = false;
            continue;
        }
        if r.status == 410 && link.is_some() {
            link = None;
            round.full = true;
            round.got.clear();
            round.removed.clear();
            continue;
        }
        if r.status != 200 {
            return Err(status_fail("Microsoft", r.status, &r.body));
        }
        for item in v.get("value").and_then(Value::as_array).into_iter().flatten() {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            if item.get("@removed").is_some() {
                round.removed.push(id.to_owned());
                continue;
            }
            let etag = item
                .get("@odata.etag")
                .or_else(|| item.get("changeKey"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            if !delta
                && job
                    .known
                    .iter()
                    .any(|(k, e)| k == id && e.is_some() && *e == etag)
            {
                round.got.push(Got {
                    rid: id.to_owned(),
                    key: String::new(),
                    etag,
                    body: None,
                });
                continue;
            }
            round.got.push(Got {
                rid: id.to_owned(),
                key: graph::event_key(item).unwrap_or_else(|| id.to_owned()),
                etag,
                body: Some(item.to_string()),
            });
        }
        if let Some(next) = v.get("@odata.nextLink").and_then(Value::as_str) {
            link = Some(next.to_owned());
            continue;
        }
        if delta {
            round.token = v
                .get("@odata.deltaLink")
                .and_then(Value::as_str)
                .map(str::to_owned);
        } else {
            // The view lists all: what is kept and not listed is gone, and
            // what is listed unchanged stays as it is.
            let listed: Vec<String> = round.got.iter().map(|g| g.rid.clone()).collect();
            round.removed.extend(
                job.known
                    .iter()
                    .filter(|(k, _)| !listed.contains(k))
                    .map(|(k, _)| k.clone()),
            );
            round.got.retain(|g| g.body.is_some());
            round.window = Some((from, to));
        }
        round.unchanged = !round.full && round.got.is_empty() && round.removed.is_empty();
        return Ok(round);
    }
    Err(Fail::Unreachable(
        "Microsoft gave more pages than a calendar may have".into(),
    ))
}

// ---------------------------------------------------------------- writes

/// What a write needs: the calendar, the entry, and the event as kept.
pub struct WriteJob {
    pub provider: String,
    pub auth: Auth,
    pub cal: Cal,
    pub out: Out,
    pub base: Fields,
    /// The event's objects as the store holds them: a Graph series' own
    /// occurrences, which a write of the series replaces.
    pub objects: Vec<Obj>,
    pub zone: TimeZone,
    pub own: Vec<String>,
    pub google: google::Urls,
    pub graph: graph::Urls,
}

/// How a write ended.
#[derive(Debug, Clone)]
pub enum Wrote {
    /// The account has it: the objects as they now stand there, and those
    /// gone; the fields that clashed, HomeSM's values kept as the other
    /// version.
    Done {
        objects: Vec<Got>,
        gone: Vec<String>,
        other: BTreeMap<String, Value>,
    },
    /// Try again later.
    Retry(String),
    /// Never: `refused`, `conflict` or `sign_in_again`, with the reason.
    Refused(&'static str, String),
}

fn change_of(out: &Out) -> Change {
    serde_json::from_str(&out.change).unwrap_or_default()
}

/// Delivers one write: reads the account's current object, merges, writes
/// only what HomeSM changed, and keeps everything else as it is.
pub async fn write(http: Arc<Client>, job: WriteJob) -> (Wrote, Option<Tokens>) {
    match job.provider.as_str() {
        "google" | "microsoft" => {
            let mut job = job;
            for renewed in [false, true] {
                let (a, t) = match access(&http, &job.auth).await {
                    Ok(x) => x,
                    Err(Fail::SignIn(s)) => return (Wrote::Refused("sign_in_again", s), None),
                    Err(e) => return (Wrote::Retry(format!("{e:?}")), None),
                };
                let w = if job.provider == "google" {
                    write_google(&http, &job, &a).await
                } else {
                    write_graph(&http, &job, &a).await
                };
                if matches!(w, Wrote::Refused("sign_in_again", _)) && !renewed && t.is_none() {
                    job.auth = job.auth.renewed();
                    continue;
                }
                return (w, t);
            }
            (Wrote::Refused("sign_in_again", "refused".into()), None)
        }
        "caldav" | "icloud" => (write_caldav(&http, &job).await, None),
        _ => (Wrote::Refused("refused", "a link is read only".into()), None),
    }
}

fn clash_only(other: BTreeMap<String, Value>) -> Wrote {
    Wrote::Done {
        objects: Vec::new(),
        gone: Vec::new(),
        other,
    }
}

async fn write_caldav(http: &Client, job: &WriteJob) -> Wrote {
    let Auth::Password(auth) = &job.auth else {
        return Wrote::Refused("sign_in_again", "no password".into());
    };
    let change = change_of(&job.out);
    for _attempt in 0..3 {
        let now = match caldav::get(http, auth, &job.out.rid).await {
            Ok(n) => n,
            Err(caldav::Fail::SignIn) => {
                return Wrote::Refused("sign_in_again", "the password was refused".into());
            }
            Err(e) => return Wrote::Retry(format!("{e:?}")),
        };
        let result = match (job.out.kind.as_str(), &now) {
            ("add", Some(_)) => {
                // Written already (a retry after the answer was lost).
                return Wrote::Done {
                    objects: now.into_iter().map(|g| got(&g)).collect(),
                    gone: Vec::new(),
                    other: BTreeMap::new(),
                };
            }
            ("add", None) => {
                let uid = crate::uid_of_href(&job.out.rid);
                let origin = job.out.cause.as_ref().map(crate::origin_text);
                let obj = ics::new_object(&uid, &change, job.out.copy_of.as_deref(), origin.as_deref());
                let text = obj.write();
                caldav::put(http, auth, &job.out.rid, &text, None)
                    .await
                    .map(|p| (p, Some(text)))
            }
            ("remove", None) => {
                return Wrote::Done {
                    objects: Vec::new(),
                    gone: vec![job.out.rid.clone()],
                    other: BTreeMap::new(),
                };
            }
            ("remove", Some(g)) if job.out.occurrence.is_none() => {
                caldav::delete(http, auth, &g.href, g.etag.as_deref())
                    .await
                    .map(|p| (p, None))
            }
            (_, None) => return Wrote::Refused("conflict", "the event is no longer in the account".into()),
            (kind, Some(g)) => {
                let Some(text) = &g.ics else {
                    return Wrote::Retry("the server gave no calendar data".into());
                };
                let mut cal = match ics::parse(text) {
                    Ok(c) => c,
                    Err(e) => return Wrote::Refused("refused", e),
                };
                let (master, _) = ics::split(&cal);
                let theirs = master
                    .map(|m| ics::fields_of(m, &job.zone, &job.own))
                    .unwrap_or_default();
                if theirs.meeting {
                    return Wrote::Refused("refused", "a meeting is never changed".into());
                }
                let change = change.resolved(&theirs, &job.zone);
                let (left, other) = merge(&job.base, &theirs, &change);
                // This and following: the overrides from the split on go to
                // the rest, out of the series that ends before them.
                let split_key = job
                    .out
                    .occurrence
                    .as_deref()
                    .and_then(|o| o.split_once('~'))
                    .map(|(_, k)| k.to_owned());
                let tail = match (kind, &split_key) {
                    ("split", Some(k)) => ics::take_overrides_from(&mut cal, k, &job.zone),
                    _ => Vec::new(),
                };
                if let Err(e) = edit_object(
                    &mut cal,
                    kind,
                    job.out.occurrence.as_deref(),
                    &left,
                    &theirs,
                    &job.zone,
                ) {
                    return Wrote::Refused("refused", e);
                }
                if left.is_empty() && kind == "change" {
                    // Every field clashed: nothing is written, and the store
                    // takes the account's object as it is now, as its body and
                    // its base, so that a restore of the other version is a
                    // change over it and not a clash again.
                    return Wrote::Done {
                        objects: vec![got(g)],
                        gone: Vec::new(),
                        other,
                    };
                }
                let text = cal.write();
                match caldav::put(http, auth, &g.href, &text, g.etag.as_deref()).await {
                    Ok(caldav::Put::Done(etag)) => {
                        let mut objects = vec![Got {
                            rid: g.href.clone(),
                            key: g.href.clone(),
                            etag,
                            body: Some(text),
                        }];
                        // This and following: the rest as a series of its own.
                        let key = job
                            .out
                            .occurrence
                            .as_deref()
                            .and_then(|o| o.split_once('~'))
                            .map(|(_, k)| k);
                        if kind == "split"
                            && let Some(rest) =
                                key.and_then(|k| crate::fields::rest_of(&theirs, &change, k, &job.zone))
                        {
                            let uid = format!("{}@homesm", crate::short(&job.out.op));
                            let href = caldav::new_href(&job.cal.remote, &uid);
                            let mut obj = ics::new_object(&uid, &rest, None, None);
                            let ez = theirs
                                .zone
                                .as_deref()
                                .and_then(TimeZone::named)
                                .unwrap_or_else(|| job.zone.clone());
                            let (was, now) = (key.and_then(crate::fields::key_when), rest.starts);
                            for o in tail {
                                let mv = |w: When| match (was, now) {
                                    (Some(a), Some(b)) if a != b => crate::fields::moved_with(&ez, a, b, w),
                                    _ => Some(w),
                                };
                                if let Some(o) = ics::moved_override(o, &uid, &mv, &job.zone) {
                                    obj.children.push(o);
                                }
                            }
                            let t2 = obj.write();
                            match caldav::put(http, auth, &href, &t2, None).await {
                                Ok(caldav::Put::Done(e2)) => objects.push(Got {
                                    rid: href.clone(),
                                    key: href,
                                    etag: e2,
                                    body: Some(t2),
                                }),
                                // There already, from an earlier try.
                                Ok(caldav::Put::Changed) => {}
                                Ok(caldav::Put::Refused(s)) => return Wrote::Refused("refused", s),
                                Err(e) => return Wrote::Retry(format!("{e:?}")),
                            }
                        }
                        return Wrote::Done {
                            objects,
                            gone: Vec::new(),
                            other,
                        };
                    }
                    other_put => other_put.map(|p| (p, None)),
                }
            }
        };
        match result {
            Ok((caldav::Put::Done(etag), text)) => {
                return Wrote::Done {
                    objects: text
                        .map(|t| Got {
                            rid: job.out.rid.clone(),
                            key: job.out.rid.clone(),
                            etag,
                            body: Some(t),
                        })
                        .into_iter()
                        .collect(),
                    gone: if job.out.kind == "remove" {
                        vec![job.out.rid.clone()]
                    } else {
                        Vec::new()
                    },
                    other: BTreeMap::new(),
                };
            }
            Ok((caldav::Put::Changed, _)) => continue,
            Ok((caldav::Put::Refused(s), _)) => return Wrote::Refused("refused", s),
            Err(caldav::Fail::SignIn) => {
                return Wrote::Refused("sign_in_again", "the password was refused".into());
            }
            Err(e) => return Wrote::Retry(format!("{e:?}")),
        }
    }
    Wrote::Retry("the object kept changing on the server".into())
}

fn got(g: &caldav::Got) -> Got {
    Got {
        rid: g.href.clone(),
        key: g.href.clone(),
        etag: g.etag.clone(),
        body: g.ics.clone(),
    }
}

/// Changes an object as a write asks: the series (`change`, `remove` of
/// one occurrence as a date left out), one occurrence (an override by its
/// original start), or this and following (`split`: the series ends, and
/// the rest is written as a series of its own by the caller).
pub fn edit_object(
    cal: &mut ics::Comp,
    kind: &str,
    occurrence: Option<&str>,
    change: &Change,
    theirs: &Fields,
    tz: &TimeZone,
) -> Result<(), String> {
    let key = occurrence
        .and_then(|o| o.split_once('~'))
        .map(|(_, k)| k.to_owned());
    if key.as_deref().is_some_and(|k| !crate::fields::key_ok(k)) {
        // Only a key in the module's own form reaches a written object.
        return Err("an occurrence the event does not have".into());
    }
    let master_ix = cal
        .children
        .iter()
        .position(|e| e.name == "VEVENT" && e.get("RECURRENCE-ID").is_none())
        .ok_or("the object holds no event")?;
    match (kind, key) {
        ("remove", Some(k)) => {
            let m = &mut cal.children[master_ix];
            let mut except = theirs.except.clone();
            if !except.contains(&k) {
                except.push(k.clone());
            }
            ics::apply(
                m,
                &Change {
                    except: Some(except),
                    ..Change::default()
                },
                theirs,
            );
            cal.children.retain(|e| {
                e.get("RECURRENCE-ID").is_none() || ics::recurrence_key(e, tz).as_deref() != Some(k.as_str())
            });
            Ok(())
        }
        ("change", Some(k)) => {
            // One occurrence: its override, made from the series if none.
            let ix = cal.children.iter().position(|e| {
                e.name == "VEVENT" && ics::recurrence_key(e, tz).as_deref() == Some(k.as_str())
            });
            let ix = match ix {
                Some(i) => i,
                None => {
                    // The occurrence's own times, from its original start.
                    let start = crate::fields::key_when(&k).ok_or("an occurrence the event does not have")?;
                    let mut o = cal.children[master_ix].clone();
                    o.remove("RRULE");
                    o.remove("EXDATE");
                    o.remove("RDATE");
                    o.lines.push(match start {
                        When::Day(_) => format!("RECURRENCE-ID;VALUE=DATE:{k}"),
                        When::At(_) => format!("RECURRENCE-ID:{k}"),
                    });
                    if let (s, Some(ms), Some(me)) = (start, theirs.starts, theirs.ends) {
                        let len = me.instant(tz) - ms.instant(tz);
                        let end = match s {
                            When::Day(d) => When::Day(d + (len / homesm_base::time::DAY).max(1)),
                            When::At(t) => When::At(t + len),
                        };
                        ics::apply(
                            &mut o,
                            &Change {
                                starts: Some(s),
                                ends: Some(end),
                                ..Change::default()
                            },
                            theirs,
                        );
                    }
                    cal.children.push(o);
                    cal.children.len() - 1
                }
            };
            let current = ics::fields_of(&cal.children[ix], tz, &[]);
            ics::apply(&mut cal.children[ix], change, &current);
            Ok(())
        }
        ("split", Some(k)) => ics::end_series(&mut cal.children[master_ix], &k),
        ("change", None) => {
            let mut change = change.clone();
            // The series' start moved: the dates it leaves out and the
            // occurrences changed on their own move with it, so that they
            // keep naming the same occurrences (RFC 5545 matches EXDATE and
            // RECURRENCE-ID by the exact original start).
            if theirs.repeat.is_some()
                && let (Some(from), Some(to)) = (theirs.starts, change.starts)
                && from != to
            {
                let ez = change
                    .zone
                    .as_deref()
                    .or(theirs.zone.as_deref())
                    .and_then(TimeZone::named)
                    .unwrap_or_else(|| tz.clone());
                let mv = |w: When| crate::fields::moved_with(&ez, from, to, w);
                if change.except.is_none() {
                    change.except = Some(
                        theirs
                            .except
                            .iter()
                            .filter_map(|k| crate::fields::key_when(k))
                            .filter_map(mv)
                            .map(crate::fields::start_key)
                            .collect(),
                    );
                }
                for o in cal
                    .children
                    .iter_mut()
                    .filter(|e| e.name == "VEVENT" && e.get("RECURRENCE-ID").is_some())
                {
                    let Some(was) = ics::recurrence_key(o, tz).and_then(|k| crate::fields::key_when(&k))
                    else {
                        continue;
                    };
                    let Some(now) = mv(was) else { continue };
                    let own = ics::fields_of(o, tz, &[]);
                    o.remove("RECURRENCE-ID");
                    o.lines.push(match now {
                        When::Day(_) => format!("RECURRENCE-ID;VALUE=DATE:{}", crate::fields::start_key(now)),
                        When::At(_) => format!("RECURRENCE-ID:{}", crate::fields::start_key(now)),
                    });
                    if own.starts.is_some_and(|s| s.instant(tz) == was.instant(tz))
                        && let Some(end) = own.ends.and_then(mv)
                    {
                        // Not moved on its own: it stays where its series is.
                        ics::apply(
                            o,
                            &Change {
                                starts: Some(now),
                                ends: Some(end),
                                ..Change::default()
                            },
                            &own,
                        );
                    }
                }
            }
            ics::apply(&mut cal.children[master_ix], &change, theirs);
            Ok(())
        }
        _ => Err("an occurrence the event does not have".into()),
    }
}

async fn write_google(http: &Client, job: &WriteJob, access: &str) -> Wrote {
    let change = change_of(&job.out);
    let cal = &job.cal.remote;
    let send = |r| async move { http.send(&r).await };
    match job.out.kind.as_str() {
        "add" => {
            let mut body = google::change_json(&change, &Fields::default(), &job.cal.zone);
            if let Some(o) = body.as_object_mut() {
                o.insert("id".into(), Value::String(job.out.rid.clone()));
                let origin = job.out.cause.as_ref().map(crate::origin_text);
                o.insert(
                    "extendedProperties".into(),
                    google::marks(job.out.copy_of.as_deref(), origin.as_deref()),
                );
            }
            let r = match send(google::insert_request(&job.google, access, cal, &body)).await {
                Ok(r) => r,
                Err(e) => return Wrote::Retry(e),
            };
            let r = if r.status == 409 {
                // Added already by an earlier try of the same write.
                match send(google::get_request(&job.google, access, cal, &job.out.rid)).await {
                    Ok(r) => r,
                    Err(e) => return Wrote::Retry(e),
                }
            } else {
                r
            };
            google_done(r, &job.out.rid, &job.out.event)
        }
        kind => {
            let key = job
                .out
                .occurrence
                .as_deref()
                .and_then(|o| o.split_once('~'))
                .map(|(_, k)| k.to_owned());
            let id = match (&key, kind) {
                (Some(k), "change" | "remove") => google::instance_id(&job.out.event, k),
                _ => job.out.event.clone(),
            };
            let current = match send(google::get_request(&job.google, access, cal, &id)).await {
                Ok(r) if r.status == 200 => r.json().unwrap_or(Value::Null),
                Ok(r) if r.status == 404 || r.status == 410 => {
                    return if kind == "remove" {
                        Wrote::Done {
                            objects: Vec::new(),
                            gone: vec![id],
                            other: BTreeMap::new(),
                        }
                    } else {
                        Wrote::Refused("conflict", "the event is no longer in the account".into())
                    };
                }
                Ok(r) if r.status == 401 => {
                    return Wrote::Refused("sign_in_again", "Google refused the sign-in".into());
                }
                Ok(r) => return Wrote::Retry(format!("Google answered {}", r.status)),
                Err(e) => return Wrote::Retry(e),
            };
            let theirs = google::fields(&current, &job.zone, cal);
            if theirs.meeting {
                return Wrote::Refused("refused", "a meeting is never changed".into());
            }
            let change = change.resolved(&theirs, &job.zone);
            let etag = current.get("etag").and_then(Value::as_str).map(str::to_owned);
            if kind == "remove" {
                return match send(google::delete_request(
                    &job.google,
                    access,
                    cal,
                    &id,
                    etag.as_deref(),
                ))
                .await
                {
                    Ok(r) if matches!(r.status, 200 | 204 | 404 | 410) => Wrote::Done {
                        objects: Vec::new(),
                        gone: vec![id],
                        other: BTreeMap::new(),
                    },
                    Ok(r) if r.status == 412 => Wrote::Retry("the event changed in Google".into()),
                    Ok(r) => Wrote::Retry(format!("Google answered {}", r.status)),
                    Err(e) => Wrote::Retry(e),
                };
            }
            let base = if key.is_some() {
                theirs.clone()
            } else {
                job.base.clone()
            };
            let (left, other) = merge(&base, &theirs, &change);
            if kind == "split" {
                let Some(k) = key else {
                    return Wrote::Refused("refused", "this and following names no occurrence".into());
                };
                let mut series = theirs.clone();
                let mut c = ics::Comp {
                    name: "VEVENT".into(),
                    lines: vec![format!("RRULE:{}", series.repeat.clone().unwrap_or_default())],
                    children: Vec::new(),
                };
                if ics::end_series(&mut c, &k).is_err() {
                    return Wrote::Refused("refused", "the event does not repeat".into());
                }
                series.repeat = c.get("RRULE").map(|p| p.value.to_owned());
                let body = google::change_json(
                    &Change {
                        repeat: Some(series.repeat.clone()),
                        ..Change::default()
                    },
                    &theirs,
                    &job.cal.zone,
                );
                return match send(google::patch_request(
                    &job.google,
                    access,
                    cal,
                    &id,
                    etag.as_deref(),
                    &body,
                ))
                .await
                {
                    Ok(r) => match google_done(r, &id, &job.out.event) {
                        Wrote::Done {
                            mut objects,
                            gone,
                            other,
                        } => {
                            // The rest as a series of its own, with an id
                            // from the write's op: a retry adds it once.
                            let mut gone = gone;
                            if let Some(rest) = crate::fields::rest_of(&theirs, &change, &k, &job.zone) {
                                let new_id = google::id_for(&job.out.op);
                                let mut body = google::change_json(&rest, &Fields::default(), &job.cal.zone);
                                if let Some(o) = body.as_object_mut() {
                                    o.insert("id".into(), Value::String(new_id.clone()));
                                }
                                match send(google::insert_request(&job.google, access, cal, &body)).await {
                                    Ok(r) if r.status == 409 => {}
                                    Ok(r) => match google_done(r, &new_id, &new_id) {
                                        Wrote::Done { objects: more, .. } => objects.extend(more),
                                        w => return w,
                                    },
                                    Err(e) => return Wrote::Retry(e),
                                }
                                match google_move_exceptions(
                                    http, job, access, &id, &theirs, &k, &rest, &new_id,
                                )
                                .await
                                {
                                    Ok((more, left)) => {
                                        objects.extend(more);
                                        gone.extend(left);
                                    }
                                    Err(w) => return w,
                                }
                            }
                            Wrote::Done { objects, gone, other }
                        }
                        w => w,
                    },
                    Err(e) => Wrote::Retry(e),
                };
            }
            if left.is_empty() {
                return clash_only(other);
            }
            let body = google::change_json(&left, &theirs, &job.cal.zone);
            match send(google::patch_request(
                &job.google,
                access,
                cal,
                &id,
                etag.as_deref(),
                &body,
            ))
            .await
            {
                Ok(r) if r.status == 412 => Wrote::Retry("the event changed in Google".into()),
                Ok(r) => match google_done(r, &id, &job.out.event) {
                    Wrote::Done { objects, gone, .. } => Wrote::Done { objects, gone, other },
                    w => w,
                },
                Err(e) => Wrote::Retry(e),
            }
        }
    }
}

/// "This and following" in Google: the series' own changed occurrences
/// from the split on (its exceptions, with `recurringEventId`) go to the
/// rest, each to the rest's occurrence of the same day (moved as its first
/// one moved), and away from the old series; a cancelled one takes the
/// rest's away. Each step is read-modify-write and can run again: the
/// objects made and the old ones gone.
#[allow(clippy::too_many_arguments)]
async fn google_move_exceptions(
    http: &Client,
    job: &WriteJob,
    access: &str,
    series: &str,
    theirs: &Fields,
    key: &str,
    rest: &Change,
    new_id: &str,
) -> Result<(Vec<Got>, Vec<String>), Wrote> {
    let cal = &job.cal.remote;
    let Some(split) = crate::fields::key_when(key) else {
        return Ok((Vec::new(), Vec::new()));
    };
    let at = split.instant(&job.zone);
    let ez = theirs
        .zone
        .as_deref()
        .and_then(TimeZone::named)
        .unwrap_or_else(|| job.zone.clone());
    let moved = |w: When| match rest.starts {
        Some(b) if b != split => crate::fields::moved_with(&ez, split, b, w),
        _ => Some(w),
    };
    let fail = |status: u16| Wrote::Retry(format!("Google answered {status}"));
    let mut made = Vec::new();
    let mut gone = Vec::new();
    for o in &job.objects {
        let Some(x) = o
            .body
            .as_deref()
            .and_then(|b| serde_json::from_str::<Value>(b).ok())
        else {
            continue;
        };
        if x.get("recurringEventId").and_then(Value::as_str) != Some(series) {
            continue;
        }
        let Some(orig) = google::original_key(&x, &job.zone).and_then(|k| crate::fields::key_when(&k)) else {
            continue;
        };
        if orig.instant(&job.zone) < at {
            continue;
        }
        let Some(to) = moved(orig) else { continue };
        let inst = google::instance_id(new_id, &crate::fields::start_key(to));
        let current = match http
            .send(&google::get_request(&job.google, access, cal, &inst))
            .await
        {
            Ok(r) if r.status == 200 => Some(r.json().unwrap_or(Value::Null)),
            Ok(r) if r.status == 404 || r.status == 410 => None,
            Ok(r) => return Err(fail(r.status)),
            Err(e) => return Err(Wrote::Retry(e)),
        };
        let etag = current
            .as_ref()
            .and_then(|c| c.get("etag"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        if x.get("status").and_then(Value::as_str) == Some("cancelled") {
            if current.is_some() {
                match http
                    .send(&google::delete_request(
                        &job.google,
                        access,
                        cal,
                        &inst,
                        etag.as_deref(),
                    ))
                    .await
                {
                    Ok(r) if matches!(r.status, 200 | 204 | 404 | 410) => {}
                    Ok(r) => return Err(fail(r.status)),
                    Err(e) => return Err(Wrote::Retry(e)),
                }
            }
        } else if let Some(c) = &current {
            let xf = google::fields(&x, &job.zone, cal);
            let now = google::fields(c, &job.zone, cal);
            let own = Change {
                title: if xf.title != theirs.title {
                    xf.title.clone()
                } else {
                    None
                },
                place: (xf.place != theirs.place).then(|| xf.place.clone()),
                notes: (xf.notes != theirs.notes).then(|| xf.notes.clone()),
                busy: (xf.busy != theirs.busy).then_some(xf.busy),
                starts: xf.starts.and_then(moved),
                ends: xf.ends.and_then(moved),
                ..Change::default()
            };
            let body = google::change_json(&own, &now, &job.cal.zone);
            match http
                .send(&google::patch_request(
                    &job.google,
                    access,
                    cal,
                    &inst,
                    etag.as_deref(),
                    &body,
                ))
                .await
            {
                Ok(r) if r.status == 412 => return Err(Wrote::Retry("the event changed in Google".into())),
                Ok(r) => match google_done(r, &inst, new_id) {
                    Wrote::Done { objects, .. } => made.extend(objects),
                    w => return Err(w),
                },
                Err(e) => return Err(Wrote::Retry(e)),
            }
        }
        // The old series' own changed occurrence goes with it.
        match http
            .send(&google::delete_request(
                &job.google,
                access,
                cal,
                &o.rid,
                o.etag.as_deref(),
            ))
            .await
        {
            Ok(r) if matches!(r.status, 200 | 204 | 404 | 410) => gone.push(o.rid.clone()),
            Ok(r) if r.status == 412 => return Err(Wrote::Retry("the event changed in Google".into())),
            Ok(r) => return Err(fail(r.status)),
            Err(e) => return Err(Wrote::Retry(e)),
        }
    }
    Ok((made, gone))
}

fn google_done(r: homesm_modkit::https::Response, id: &str, event: &str) -> Wrote {
    match r.status {
        200 | 201 => {
            let v = r.json().unwrap_or(Value::Null);
            Wrote::Done {
                objects: vec![Got {
                    rid: v.get("id").and_then(Value::as_str).unwrap_or(id).to_owned(),
                    key: google::event_key(&v).unwrap_or_else(|| event.to_owned()),
                    etag: v.get("etag").and_then(Value::as_str).map(str::to_owned),
                    body: Some(v.to_string()),
                }],
                gone: Vec::new(),
                other: BTreeMap::new(),
            }
        }
        401 => Wrote::Refused("sign_in_again", "Google refused the sign-in".into()),
        403 => Wrote::Refused(
            "refused",
            "Google refused the write: the account may not write into this calendar".into(),
        ),
        s if s >= 500 || s == 429 => Wrote::Retry(format!("Google answered {s}")),
        s => Wrote::Refused("refused", format!("Google answered {s}")),
    }
}

/// Graph's answer to a write as its end: the object as it now stands
/// (`id` when the answer names none), or why not.
fn graph_done(r: homesm_modkit::https::Response, id: &str) -> Wrote {
    match r.status {
        200 | 201 => {
            let v = r.json().unwrap_or(Value::Null);
            Wrote::Done {
                objects: vec![graph_got(&v, id)],
                gone: Vec::new(),
                other: BTreeMap::new(),
            }
        }
        204 => Wrote::Done {
            objects: Vec::new(),
            gone: vec![id.to_owned()],
            other: BTreeMap::new(),
        },
        s => graph_fail(s),
    }
}

fn graph_fail(status: u16) -> Wrote {
    match status {
        401 => Wrote::Refused("sign_in_again", "Microsoft refused the sign-in".into()),
        403 => Wrote::Refused("refused", "Microsoft refused the write".into()),
        412 => Wrote::Retry("the event changed in Outlook".into()),
        s if s >= 500 || s == 429 => Wrote::Retry(format!("Microsoft answered {s}")),
        s => Wrote::Refused("refused", format!("Microsoft answered {s}")),
    }
}

fn graph_got(v: &Value, id: &str) -> Got {
    Got {
        rid: v.get("id").and_then(Value::as_str).unwrap_or(id).to_owned(),
        key: graph::event_key(v).unwrap_or_else(|| id.to_owned()),
        etag: v.get("@odata.etag").and_then(Value::as_str).map(str::to_owned),
        body: Some(v.to_string()),
    }
}

/// The account's object `id`; none when it is gone.
async fn graph_get(http: &Client, job: &WriteJob, access: &str, id: &str) -> Result<Option<Value>, Wrote> {
    match http.send(&graph::get_request(&job.graph, access, id)).await {
        Ok(r) if r.status == 200 => Ok(Some(r.json().unwrap_or(Value::Null))),
        Ok(r) if r.status == 404 || r.status == 410 => Ok(None),
        Ok(r) => Err(graph_fail(r.status)),
        Err(e) => Err(Wrote::Retry(e)),
    }
}

/// A series' instances from `from` to `to`, page by page, at most
/// [`graph::MAX_PAGES`] pages: a longer series is refused, never cut.
async fn graph_instances(
    http: &Client,
    job: &WriteJob,
    access: &str,
    master: &str,
    from: i64,
    to: i64,
) -> Result<Vec<Value>, Wrote> {
    let mut out = Vec::new();
    let mut link: Option<String> = None;
    for _ in 0..graph::MAX_PAGES {
        let req = graph::instances_request(&job.graph, access, master, link.as_deref(), from, to);
        let r = http.send(&req).await.map_err(Wrote::Retry)?;
        if r.status != 200 {
            return Err(graph_fail(r.status));
        }
        let v = r.json().unwrap_or(Value::Null);
        if let Some(items) = v.get("value").and_then(Value::as_array) {
            out.extend(items.iter().cloned());
        }
        match v.get("@odata.nextLink").and_then(Value::as_str) {
            Some(n) => link = Some(n.to_owned()),
            None => return Ok(out),
        }
    }
    Err(Wrote::Refused(
        "refused",
        "the series has more occurrences than HomeSM changes at once: change it in Outlook".into(),
    ))
}

/// The objects of the event the store holds that start at `at` or later
/// (by their original start): those a split ends in the account.
fn from_on(objects: &[Obj], at: i64) -> Vec<String> {
    objects
        .iter()
        .filter(|o| {
            o.body
                .as_deref()
                .and_then(|b| serde_json::from_str::<Value>(b).ok())
                .filter(|v| !graph::is_master(v))
                .and_then(|v| graph::original_start(&v))
                .is_some_and(|t| t >= at)
        })
        .map(|o| o.rid.clone())
        .collect()
}

async fn write_graph(http: &Client, job: &WriteJob, access: &str) -> Wrote {
    let change = change_of(&job.out);
    let send = |r| async move { http.send(&r).await };
    if job.out.kind == "add" {
        let mut body = match graph::change_json(&change, &Fields::default(), &job.cal.zone) {
            Ok(b) => b,
            Err(e) => return Wrote::Refused("refused", e),
        };
        if let Some(o) = body.as_object_mut() {
            o.insert(
                "transactionId".into(),
                Value::String(graph::transaction_id(&job.out.op)),
            );
            if let Some(c) = &job.out.copy_of {
                o.insert(
                    "singleValueExtendedProperties".into(),
                    serde_json::json!([{"id": graph::PROP_EVENT, "value": c}]),
                );
            }
        }
        return match send(graph::create_request(&job.graph, access, &job.cal.remote, &body)).await {
            Ok(r) => graph_done(r, &job.out.rid),
            Err(e) => Wrote::Retry(e),
        };
    }
    let kind = job.out.kind.as_str();
    let id = job.out.rid.clone();
    let current = match graph_get(http, job, access, &id).await {
        Ok(Some(v)) => v,
        Ok(None) if kind == "remove" => {
            return Wrote::Done {
                objects: Vec::new(),
                gone: vec![id],
                other: BTreeMap::new(),
            };
        }
        Ok(None) => return Wrote::Refused("conflict", "the event is no longer in the account".into()),
        Err(w) => return w,
    };
    let theirs = graph::fields(&current, &job.own);
    if theirs.meeting {
        return Wrote::Refused("refused", "a meeting is never changed".into());
    }
    let key = job
        .out
        .occurrence
        .as_deref()
        .and_then(|o| o.split_once('~'))
        .map(|(_, k)| k.to_owned());
    match (graph::master_id(&current), key) {
        (Some(m), Some(k)) if kind == "split" => {
            return graph_split(http, job, access, &m, &k, &change).await;
        }
        _ if kind == "split" => {
            return Wrote::Refused(
                "refused",
                "this and following names an occurrence of a series".into(),
            );
        }
        (Some(m), None) => return graph_series(http, job, access, &m, kind, &change).await,
        _ => {}
    }
    // One event, or one occurrence of a series.
    if kind == "remove" {
        return match send(graph::delete_request(&job.graph, access, &id)).await {
            Ok(r) if matches!(r.status, 200 | 204 | 404 | 410) => Wrote::Done {
                objects: Vec::new(),
                gone: vec![id],
                other: BTreeMap::new(),
            },
            Ok(r) => graph_fail(r.status),
            Err(e) => Wrote::Retry(e),
        };
    }
    let (left, other) = merge(&job.base, &theirs, &change);
    if left.is_empty() {
        return clash_only(other);
    }
    let body = match graph::change_json(&left, &theirs, &job.cal.zone) {
        Ok(b) => b,
        Err(e) => return Wrote::Refused("refused", e),
    };
    let etag = current
        .get("@odata.etag")
        .and_then(Value::as_str)
        .map(str::to_owned);
    match send(graph::patch_request(
        &job.graph,
        access,
        &id,
        etag.as_deref(),
        &body,
    ))
    .await
    {
        Ok(r) => match graph_done(r, &id) {
            Wrote::Done { objects, gone, .. } => Wrote::Done { objects, gone, other },
            w => w,
        },
        Err(e) => Wrote::Retry(e),
    }
}

/// A series written as a whole: its master changed (its recurrence moved
/// along when its days move) or removed. The occurrences in the window are
/// read again, so that the store holds them as the account now has them,
/// with the master as the series' own object.
async fn graph_series(
    http: &Client,
    job: &WriteJob,
    access: &str,
    master_id: &str,
    kind: &str,
    change: &Change,
) -> Wrote {
    let mine: Vec<String> = job.objects.iter().map(|o| o.rid.clone()).collect();
    let master = match graph_get(http, job, access, master_id).await {
        Ok(Some(v)) => v,
        Ok(None) if kind == "remove" => {
            return Wrote::Done {
                objects: Vec::new(),
                gone: mine,
                other: BTreeMap::new(),
            };
        }
        Ok(None) => return Wrote::Refused("conflict", "the event is no longer in the account".into()),
        Err(w) => return w,
    };
    let theirs = graph::fields(&master, &job.own);
    if theirs.meeting {
        return Wrote::Refused("refused", "a meeting is never changed".into());
    }
    if kind == "remove" {
        return match http
            .send(&graph::delete_request(&job.graph, access, master_id))
            .await
        {
            Ok(r) if matches!(r.status, 200 | 204 | 404 | 410) => Wrote::Done {
                objects: Vec::new(),
                gone: mine,
                other: BTreeMap::new(),
            },
            Ok(r) => graph_fail(r.status),
            Err(e) => Wrote::Retry(e),
        };
    }
    let change = change.resolved(&theirs, &job.zone);
    // The series' last synced copy where the store keeps its master; else
    // the account's own, so that HomeSM's change is written as it is.
    let base: Fields = job
        .objects
        .iter()
        .find(|o| o.rid == master_id)
        .and_then(|o| o.base.as_deref())
        .and_then(|b| serde_json::from_str(b).ok())
        .unwrap_or_else(|| theirs.clone());
    let (left, other) = merge(&base, &theirs, &change);
    if left.is_empty() {
        return clash_only(other);
    }
    let mut body = match graph::change_json(&left, &theirs, &job.cal.zone) {
        Ok(b) => b,
        Err(e) => return Wrote::Refused("refused", e),
    };
    let rz = graph::recurrence_zone(&master, &job.zone);
    let day = |w: When| match w {
        When::Day(d) => d,
        When::At(t) => rz.local_day(t),
    };
    if let (Some(new), Some(old)) = (left.starts, theirs.starts)
        && day(new) != day(old)
    {
        // Every occurrence moves to another day: so do the recurrence's
        // weekdays, day of the month and first day.
        match graph::moved_recurrence(&master, day(new) - day(old), day(new)) {
            Some(rec) => body["recurrence"] = rec,
            None => {
                return Wrote::Refused(
                    "refused",
                    "Outlook keeps this repeat by a weekday of the month: move the series in Outlook".into(),
                );
            }
        }
    }
    let etag = master
        .get("@odata.etag")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let v = match http
        .send(&graph::patch_request(
            &job.graph,
            access,
            master_id,
            etag.as_deref(),
            &body,
        ))
        .await
    {
        Ok(r) if r.status == 200 => r.json().unwrap_or(Value::Null),
        Ok(r) => return graph_fail(r.status),
        Err(e) => return Wrote::Retry(e),
    };
    let now = now_ms();
    // Written; when its occurrences cannot be read now, the next read
    // brings them.
    let list = graph_instances(
        http,
        job,
        access,
        master_id,
        now - crate::BACK,
        now + crate::AHEAD,
    )
    .await
    .unwrap_or_default();
    let mut objects = vec![graph_got(&v, master_id)];
    objects.extend(list.iter().map(|i| graph_got(i, "")));
    let gone = if list.is_empty() {
        Vec::new()
    } else {
        mine.into_iter()
            .filter(|r| !objects.iter().any(|o| o.rid == *r))
            .collect()
    };
    Wrote::Done { objects, gone, other }
}

/// The master's range ended on the day before `split_day`.
async fn graph_end(
    http: &Client,
    job: &WriteJob,
    access: &str,
    master: &Value,
    master_id: &str,
    split_day: i64,
) -> Result<Value, Wrote> {
    let Some(rec) = graph::ended_before(master, split_day) else {
        return Err(Wrote::Refused("refused", "the event does not repeat".into()));
    };
    let body = serde_json::json!({ "recurrence": rec });
    let etag = master.get("@odata.etag").and_then(Value::as_str);
    match http
        .send(&graph::patch_request(&job.graph, access, master_id, etag, &body))
        .await
    {
        Ok(r) if r.status == 200 => Ok(r.json().unwrap_or(Value::Null)),
        Ok(r) => Err(graph_fail(r.status)),
        Err(e) => Err(Wrote::Retry(e)),
    }
}

/// "This and following" in Outlook, one write retried as a whole: the
/// series' rest made as a series of its own (once, by a `transactionId`
/// from the write's op), the overrides and dates left out from the split
/// on moved to it, and only then the master's range ended the day before
/// the split, so that a try cut short can always be made again from what
/// the account still holds. From the series' first day on it is the
/// series itself; a series already ended before the split is one an
/// earlier try finished.
async fn graph_split(
    http: &Client,
    job: &WriteJob,
    access: &str,
    master_id: &str,
    key: &str,
    change: &Change,
) -> Wrote {
    let Some(split) = crate::fields::key_when(key) else {
        return Wrote::Refused("refused", "an occurrence the event does not have".into());
    };
    let master = match graph_get(http, job, access, master_id).await {
        Ok(Some(v)) => v,
        Ok(None) => return Wrote::Refused("conflict", "the event is no longer in the account".into()),
        Err(w) => return w,
    };
    let theirs = graph::fields(&master, &job.own);
    if theirs.meeting {
        return Wrote::Refused("refused", "a meeting is never changed".into());
    }
    let rz = graph::recurrence_zone(&master, &job.zone);
    let split_at = split.instant(&rz);
    let split_day = match split {
        When::Day(d) => d,
        When::At(t) => rz.local_day(t),
    };
    let Some((first_day, last_day)) = graph::series_days(&master) else {
        return Wrote::Refused("refused", "the event does not repeat".into());
    };
    if split_day <= first_day {
        let kind = if change.is_empty() { "remove" } else { "change" };
        return graph_series(http, job, access, master_id, kind, change).await;
    }
    let gone_here = from_on(&job.objects, split_at);
    if last_day.is_some_and(|l| l < split_day) {
        // Ended before the split already: an earlier try did it all.
        return Wrote::Done {
            objects: Vec::new(),
            gone: gone_here,
            other: BTreeMap::new(),
        };
    }
    let now = now_ms();
    // The old series from the split on: to its own end, or where a count
    // ends it; a series with no end within the window.
    let numbered = master.pointer("/recurrence/range/type").and_then(Value::as_str) == Some("numbered");
    let until = match last_day {
        Some(l) => rz.at_day_time(l + 1, 0),
        None if numbered => split_at + crate::LOOK_AHEAD,
        None => now + crate::AHEAD,
    };
    // A changed or cancelled occurrence past what is read would be lost
    // when the old range ends: the split is refused, never cut.
    let (changed, cancelled) = match http
        .send(&graph::changed_request(&job.graph, access, master_id))
        .await
    {
        Ok(r) if r.status == 200 => graph::changed_of(&r.json().unwrap_or(Value::Null)),
        Ok(r) => return graph_fail(r.status),
        Err(e) => return Wrote::Retry(e),
    };
    let last_read = rz.local_day(until.max(split_at + DAY));
    if changed.iter().any(|t| *t >= until.max(split_at + DAY)) || cancelled.iter().any(|d| *d >= last_read) {
        return Wrote::Refused(
            "refused",
            "Outlook holds changed occurrences of this series more than 13 months ahead: split it in Outlook"
                .into(),
        );
    }
    let old = match graph_instances(http, job, access, master_id, split_at, until.max(split_at + DAY)).await {
        Ok(l) => l,
        Err(w) => return w,
    };
    let length = match (theirs.starts, theirs.ends) {
        (Some(s), Some(e)) => (e.instant(&rz) - s.instant(&rz)).max(0),
        _ => 0,
    };
    let mut gone: Vec<String> = old
        .iter()
        .filter_map(|o| o.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    for r in gone_here {
        if !gone.contains(&r) {
            gone.push(r);
        }
    }
    if change.is_empty() {
        // Removed from here on: the series ends, nothing new is made.
        return match graph_end(http, job, access, &master, master_id, split_day).await {
            Ok(v) => Wrote::Done {
                objects: vec![graph_got(&v, master_id)],
                gone,
                other: BTreeMap::new(),
            },
            Err(w) => w,
        };
    }
    // The rest as a series of its own: the master's own fields, the change
    // on them, its first occurrence where the split one is (or moves to).
    let starts = change.starts.unwrap_or(split);
    let ends = change.ends.unwrap_or(match starts {
        When::Day(d) => When::Day(d + (length / DAY).max(1)),
        When::At(t) => When::At(t + length),
    });
    let rest_day = match starts {
        When::Day(d) => d,
        When::At(t) => rz.local_day(t),
    };
    let last = old
        .iter()
        .filter_map(graph::original_start)
        .max()
        .map(|t| rz.local_day(t));
    let shift = rest_day - split_day;
    if old.is_empty() && (last_day.is_some() || numbered) {
        // Nothing of the series is left after the split: it ends there.
        return match graph_end(http, job, access, &master, master_id, split_day).await {
            Ok(v) => Wrote::Done {
                objects: vec![graph_got(&v, master_id)],
                gone,
                other: BTreeMap::new(),
            },
            Err(w) => w,
        };
    }
    let Some(rec) = graph::rest_recurrence(&master, rest_day, last.map(|l| l + shift), shift) else {
        return Wrote::Refused(
            "refused",
            "Outlook keeps this repeat by a weekday of the month: move these occurrences in Outlook".into(),
        );
    };
    let mut body = serde_json::Map::new();
    for k in graph::REST_FIELDS {
        if let Some(v) = master.get(*k) {
            body.insert((*k).to_owned(), v.clone());
        }
    }
    let own_change = Change {
        starts: Some(starts),
        ends: Some(ends),
        ..change.clone()
    };
    match graph::change_json(&own_change, &theirs, &job.cal.zone) {
        Ok(Value::Object(m)) => body.extend(m),
        Ok(_) => {}
        Err(e) => return Wrote::Refused("refused", e),
    }
    body.insert("recurrence".into(), rec);
    body.insert(
        "transactionId".into(),
        Value::String(graph::transaction_id(&job.out.op)),
    );
    let made = match http
        .send(&graph::create_request(
            &job.graph,
            access,
            &job.cal.remote,
            &Value::Object(body),
        ))
        .await
    {
        Ok(r) if matches!(r.status, 200 | 201) => r.json().unwrap_or(Value::Null),
        Ok(r) => return graph_fail(r.status),
        Err(e) => return Wrote::Retry(e),
    };
    let Some(new_id) = made.get("id").and_then(Value::as_str).map(str::to_owned) else {
        return Wrote::Retry("Outlook gave the new series no id".into());
    };
    // The overrides and the dates left out, moved to the same days of the
    // rest (by as many days as its first one moved).
    let rest_at = starts.instant(&rz);
    let mut rest = match graph_instances(
        http,
        job,
        access,
        &new_id,
        rest_at,
        until.max(split_at + DAY) + shift * DAY,
    )
    .await
    {
        Ok(l) => l,
        Err(w) => return w,
    };
    let day_of = |v: &Value| graph::original_start(v).map(|t| rz.local_day(t));
    let old_days: Vec<i64> = old.iter().filter_map(|o| day_of(o).map(|d| d + shift)).collect();
    let last_old = old_days.iter().copied().max();
    for o in &old {
        if o.get("type").and_then(Value::as_str) != Some("exception") {
            continue;
        }
        let (Some(at), Some(d)) = (graph::original_start(o), day_of(o)) else {
            continue;
        };
        let own = graph::own_of(o, &master, (at, at + length));
        if own.is_empty() {
            continue;
        }
        let Some(n) = rest.iter_mut().find(|n| day_of(n) == Some(d + shift)) else {
            continue;
        };
        let Some(nid) = n.get("id").and_then(Value::as_str).map(str::to_owned) else {
            continue;
        };
        match http
            .send(&graph::patch_request(
                &job.graph,
                access,
                &nid,
                None,
                &Value::Object(own),
            ))
            .await
        {
            Ok(r) if r.status == 200 => *n = r.json().unwrap_or(Value::Null),
            Ok(r) => return graph_fail(r.status),
            Err(e) => return Wrote::Retry(e),
        }
    }
    let mut left_out = Vec::new();
    for n in &rest {
        let Some(d) = day_of(n) else { continue };
        if last_old.is_some_and(|l| d <= l) && !old_days.contains(&d) {
            left_out.push(n.get("id").and_then(Value::as_str).unwrap_or_default().to_owned());
        }
    }
    for nid in left_out.iter().filter(|n| !n.is_empty()) {
        match http.send(&graph::delete_request(&job.graph, access, nid)).await {
            Ok(r) if matches!(r.status, 200 | 204 | 404 | 410) => {}
            Ok(r) => return graph_fail(r.status),
            Err(e) => return Wrote::Retry(e),
        }
    }
    rest.retain(|n| {
        n.get("id")
            .and_then(Value::as_str)
            .is_none_or(|i| !left_out.iter().any(|x| x == i))
    });
    // Only now the old series ends; refused for good, the rest made here
    // goes again, so that the account never keeps both.
    let ended = match graph_end(http, job, access, &master, master_id, split_day).await {
        Ok(v) => v,
        Err(Wrote::Refused(reason, why)) => {
            let _ = http
                .send(&graph::delete_request(&job.graph, access, &new_id))
                .await;
            return Wrote::Refused(reason, why);
        }
        Err(w) => return w,
    };
    let mut objects = vec![graph_got(&ended, master_id), graph_got(&made, &new_id)];
    objects.extend(rest.iter().map(|n| graph_got(n, "")));
    Wrote::Done {
        objects,
        gone,
        other: BTreeMap::new(),
    }
}

/// An account's tokens for a task: the refresh token and the app it came
/// from.
pub fn oauth_auth(app: App, account: &Account, access: Option<Tokens>) -> Auth {
    Auth::OAuth {
        app: Box::new(app),
        refresh: account.secrets.refresh.clone(),
        access,
    }
}
