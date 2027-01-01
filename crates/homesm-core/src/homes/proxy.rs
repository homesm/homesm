//! Opening a linked home: this core passes the browser's requests and its
//! event connection on to the other home with the link's token, so the
//! browser stays on one address and only this core reaches the other.
//! Bounded per link: requests at once and per minute, the sizes of bodies,
//! answers and frames, the time a request takes, event connections, and the
//! time a frame to the browser is written within.

use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::IntoResponse;
use futures_util::{SinkExt, StreamExt};
use homesm_base::time::{MINUTE, now_ms};
use tokio_tungstenite::tungstenite::Message as TMessage;
use tokio_tungstenite::tungstenite::protocol::CloseFrame as TCloseFrame;

use super::client::{self, EventsError};
use super::{LinkState, need_multihome, not_reached, own_link, reached};
use crate::api::{ApiError, Auth, R, Raw, St};
use crate::core::Core;

/// Requests of one link in progress at once.
pub const AT_ONCE: usize = 8;
/// Requests of one link within a minute.
pub const PER_MINUTE: u32 = 300;
/// The largest answer passed on.
pub const ANSWER: usize = 4 * 1024 * 1024;
/// The time one request may take.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// Event connections of one link at once, and the largest frame.
pub const EVENTS: usize = 4;
pub const FRAME: usize = 1024 * 1024;

/// What one link is using now.
#[derive(Debug, Default)]
pub struct Gate {
    running: usize,
    minute_start: i64,
    in_minute: u32,
    events: usize,
}

/// Lets a request of a link through its limits, or says why not.
fn enter(core: &Core, link: &str) -> Result<(), ApiError> {
    let now = now_ms();
    let mut h = core.homes.lock();
    let g = h.gates.entry(link.to_owned()).or_default();
    if now - g.minute_start >= MINUTE {
        g.minute_start = now;
        g.in_minute = 0;
    }
    if g.running >= AT_ONCE || g.in_minute >= PER_MINUTE {
        let mut e = ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "limit_reached",
            "too many requests to the other home; wait a moment",
        );
        e.retry_after_s = Some(if g.running >= AT_ONCE {
            1
        } else {
            (MINUTE - (now - g.minute_start)) / 1000 + 1
        });
        return Err(e);
    }
    g.running += 1;
    g.in_minute += 1;
    Ok(())
}

fn leave(core: &Core, link: &str) {
    if let Some(g) = core.homes.lock().gates.get_mut(link) {
        g.running = g.running.saturating_sub(1);
    }
}

fn withdrawn() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "link_withdrawn",
        "the other home withdrew this link",
    )
}

/// Headers of the browser's request passed on; the cookie and any
/// authorization never are.
const PASSED: &[header::HeaderName] = &[header::CONTENT_TYPE, header::ACCEPT, header::ACCEPT_LANGUAGE];
/// Headers of the other home's answer passed back.
const BACK: &[&str] = &["content-type", "x-change", "retry-after", "content-disposition"];
/// Said with every answer passed back. What the other home sends, and what
/// type it says it is, are that home's to choose (and anyone's who is on the
/// way: a link is plain HTTP), but the browser takes it as this home's own:
/// opened as a page, a document must run nothing here and have nothing of
/// this home's, the signed-in person's cookie first. A picture shown on a
/// page, a file saved and what the web UI reads are as they were.
const POLICY: &str = "default-src 'none'; sandbox";

/// `/homes/{id}/api/{*path}`: a request to the other home's API.
pub async fn api(
    State(core): St,
    Auth(p): Auth,
    Path((id, path)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    method: Method,
    headers: HeaderMap,
    Raw(body): Raw,
) -> R {
    need_multihome(&core, &p)?;
    let l = own_link(&core, &p, &id)?;
    if l.token.is_empty() {
        return Err(withdrawn());
    }
    if path.split('/').any(|s| s == ".." || s == ".") || path.contains(['\\', '#']) {
        return Err(ApiError::bad_request("not a path of the API"));
    }
    let addr = super::parse_address(&l.address).map_err(|e| ApiError::internal(e.to_owned()))?;
    let mut target = format!("/api/v1/{}", path.trim_start_matches('/'));
    if let Some(q) = query.filter(|q| !q.is_empty()) {
        target.push('?');
        target.push_str(&q);
    }
    enter(&core, &l.id)?;
    let mut req = client::Req::new(method, &target)
        .token(&l.token)
        .body(body)
        .limit(ANSWER)
        .timeout(TIMEOUT);
    for name in PASSED {
        if let Some(v) = headers.get(name) {
            req = req.header(name.clone(), v.clone());
        }
    }
    let answer = client::send(&addr, req).await;
    leave(&core, &l.id);
    let a = match answer {
        Ok(a) => a,
        Err(e) => {
            not_reached(&core, &l.id, LinkState::Unreachable, e.clone());
            return Err(super::unreachable(e));
        }
    };
    if a.status == StatusCode::UNAUTHORIZED {
        not_reached(&core, &l.id, LinkState::Withdrawn, "it refused the link".into());
        return Err(withdrawn());
    }
    reached(&core, &l.id, None);
    let mut res = (a.status, a.body).into_response();
    for name in BACK {
        if let Some(v) = a.headers.get(*name) {
            res.headers_mut().insert(*name, v.clone());
        }
    }
    if path.starts_with("cards/") {
        // A card someone made, of the other home: held by this home to what
        // it holds its own to, whatever the other one sends.
        crate::cards::framed(&mut res);
    } else {
        res.headers_mut()
            .insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(POLICY));
    }
    Ok(res)
}

/// `/homes/{id}/events`: the other home's event connection.
pub async fn events(
    _: crate::ws::OwnPage,
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    ws: WebSocketUpgrade,
) -> R {
    need_multihome(&core, &p)?;
    let l = own_link(&core, &p, &id)?;
    if l.token.is_empty() {
        return Err(withdrawn());
    }
    let addr = super::parse_address(&l.address).map_err(|e| ApiError::internal(e.to_owned()))?;
    {
        let mut h = core.homes.lock();
        let g = h.gates.entry(l.id.clone()).or_default();
        if g.events >= EVENTS {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "limit_reached",
                "too many open connections to the other home",
            ));
        }
        g.events += 1;
    }
    let other = match client::events(&addr, &l.token, FRAME).await {
        Ok(o) => o,
        Err(e) => {
            if let Some(g) = core.homes.lock().gates.get_mut(&l.id) {
                g.events = g.events.saturating_sub(1);
            }
            return Err(match e {
                EventsError::Refused => {
                    not_reached(&core, &l.id, LinkState::Withdrawn, "it refused the link".into());
                    withdrawn()
                }
                EventsError::Status(s) if s == StatusCode::TOO_MANY_REQUESTS => ApiError::new(
                    s,
                    "limit_reached",
                    "the other home has too many connections open for this person",
                ),
                EventsError::Status(s) => super::unreachable(format!("it answered HTTP {}", s.as_u16())),
                EventsError::Unreachable(e) => {
                    not_reached(&core, &l.id, LinkState::Unreachable, e.clone());
                    super::unreachable(e)
                }
            });
        }
    };
    reached(&core, &l.id, None);
    let closed = core.homes.lock().closer(&l.id);
    let link = l.id.clone();
    // The browser sends what it sends on its own event connection: the
    // same read buffer (`ws::READ_BUFFER`), not tungstenite's 128 KiB.
    Ok(ws
        .max_message_size(FRAME)
        .read_buffer_size(crate::ws::READ_BUFFER)
        .on_upgrade(move |socket| async move {
            pump(&core, socket, other, closed).await;
            if let Some(g) = core.homes.lock().gates.get_mut(&link) {
                g.events = g.events.saturating_sub(1);
            }
        })
        .into_response())
}

/// The time a frame to the browser is written within: the event
/// connection's (`ws::PONG_WAIT`, 30 s), so that a browser that reads
/// nothing while the other home's frames come holds neither this
/// connection nor one of the link's [`EVENTS`], as on its own event
/// connection (ws.rs). A test's is the tests' (`ws::TEST_PONG_WAIT`).
/// The pings are the other home's, passed on both ways.
#[cfg(not(test))]
const WRITE_WITHIN: Duration = crate::ws::PONG_WAIT;
#[cfg(test)]
const WRITE_WITHIN: Duration = crate::ws::TEST_PONG_WAIT;

/// Passes frames both ways until either side ends, or the link does, or the
/// core stops, or a frame to the browser is not written within
/// [`WRITE_WITHIN`]: then the browser is told that the server is going away
/// (1001), as on its own event connection (ws.rs), and the other home's
/// connection is closed, at most [`crate::ws::CLOSE_WAIT`] waited for.
async fn pump(
    core: &Core,
    mut browser: WebSocket,
    mut other: client::Events,
    mut closed: tokio::sync::watch::Receiver<bool>,
) {
    // Made before the loop: the core's stop is not missed between two turns.
    let stopped = core.stop.notified();
    tokio::pin!(stopped);
    loop {
        tokio::select! {
            _ = &mut stopped => {
                crate::ws::going_away(&mut browser).await;
                let _ = tokio::time::timeout(crate::ws::CLOSE_WAIT, other.close(None)).await;
                return;
            }
            changed = closed.changed() => {
                if changed.is_err() || *closed.borrow() {
                    let withdrawn = Message::Close(Some(CloseFrame {
                        code: axum::extract::ws::close_code::POLICY,
                        reason: "link_withdrawn".into(),
                    }));
                    crate::ws::put(&mut browser, withdrawn, WRITE_WITHIN).await;
                    let _ = tokio::time::timeout(crate::ws::CLOSE_WAIT, other.close(None)).await;
                    return;
                }
            }
            m = browser.recv() => {
                let Some(Ok(m)) = m else {
                    let _ = tokio::time::timeout(crate::ws::CLOSE_WAIT, other.close(None)).await;
                    return;
                };
                let out = match m {
                    Message::Text(t) => TMessage::Text(t.as_str().into()),
                    Message::Ping(b) => TMessage::Ping(b),
                    Message::Pong(b) => TMessage::Pong(b),
                    Message::Binary(_) => continue,
                    Message::Close(_) => {
                        let _ = other.close(None).await;
                        return;
                    }
                };
                if other.send(out).await.is_err() {
                    crate::ws::put(&mut browser, Message::Close(None), WRITE_WITHIN).await;
                    return;
                }
            }
            m = other.next() => {
                let Some(Ok(m)) = m else {
                    crate::ws::put(&mut browser, Message::Close(None), WRITE_WITHIN).await;
                    return;
                };
                let out = match m {
                    TMessage::Text(t) => Message::Text(t.as_str().into()),
                    TMessage::Ping(b) => Message::Ping(b),
                    TMessage::Pong(b) => Message::Pong(b),
                    TMessage::Close(f) => {
                        let frame = f.map(|TCloseFrame { code, reason }| CloseFrame {
                            code: code.into(),
                            reason: reason.as_str().into(),
                        });
                        crate::ws::put(&mut browser, Message::Close(frame), WRITE_WITHIN).await;
                        return;
                    }
                    _ => continue,
                };
                if !crate::ws::put(&mut browser, out, WRITE_WITHIN).await {
                    let _ = tokio::time::timeout(crate::ws::CLOSE_WAIT, other.close(None)).await;
                    return;
                }
            }
        }
    }
}
