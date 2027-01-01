//! A web service that rules send requests to (the step `web_request`,
//! docs/modules/messages.md, "A web service for rules"): its address and a
//! secret header are kept with the other secrets, and a rule's request
//! names only the method, the address after the service's own, plain
//! headers and a body. Each request is sent once, never again by itself, as
//! it may not be safe to send twice: an answer of 2xx is `confirmed` with
//! the answer's status and the first 1,000 characters of its body as the
//! command's result; any other answer, or none, is `failed` with why.

use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::time::Instant;

use homesm_base::Data;
use homesm_modkit::Notifier;
use homesm_modkit::https::{Client, Method, Request, parse_url};
use homesm_protocol::{OpState, Operation};
use tokio::sync::mpsc;
use tokio::time::Duration;

use crate::webhook::parse_header;

/// The capability of a web service's part, and its command.
pub const CAPABILITY: &str = "web_request";
pub const COMMAND: &str = "request";
/// The largest answer read; the result keeps its first 1,000 characters.
const LIMIT: usize = 64 * 1024;
const MAX_RESULT: usize = 1000;
/// Requests to one service in any minute.
pub const PER_MINUTE: usize = 60;
/// The longest a request takes.
const LONGEST: Duration = Duration::from_secs(55);

/// One request, as the command asked for it.
#[derive(Debug, Clone)]
pub struct Call {
    pub op: String,
    pub deadline: Instant,
    pub method: Method,
    pub path: String,
    pub body: Option<(String, Vec<u8>)>,
    pub headers: Vec<(String, String)>,
}

fn text(args: &BTreeMap<String, Data>, k: &str) -> Option<String> {
    args.get(k).and_then(|d| d.as_str()).map(str::to_owned)
}

/// A request from the command's arguments.
pub fn call_from(op: &str, deadline: Instant, args: &BTreeMap<String, Data>) -> Result<Call, String> {
    for k in args.keys() {
        if !["method", "path", "body", "content_type", "headers"].contains(&k.as_str()) {
            return Err(format!("request takes no argument {k}"));
        }
    }
    let method = match text(args, "method").as_deref() {
        Some("get") => Method::GET,
        Some("post") => Method::POST,
        Some("put") => Method::PUT,
        Some("patch") => Method::PATCH,
        Some("delete") => Method::DELETE,
        _ => return Err("method: get, post, put, patch or delete".into()),
    };
    let path = text(args, "path").unwrap_or_default();
    if path.chars().count() > 1000 || path.contains(['\r', '\n', ' ', '#']) || path.contains("..") {
        return Err(
            "path: an address after the service's own, at most 1,000 characters, without spaces".into(),
        );
    }
    if !(path.is_empty() || path.starts_with('/') || path.starts_with('?')) {
        return Err("path: it begins with / or ?".into());
    }
    let body = match text(args, "body") {
        Some(b) if b.chars().count() > 8000 => return Err("body: at most 8,000 characters".into()),
        Some(b) => {
            let ct = text(args, "content_type").unwrap_or_else(|| "application/json".to_owned());
            if ct.contains(['\r', '\n']) || ct.len() > 100 {
                return Err("content_type: a type such as application/json".into());
            }
            Some((ct, b.into_bytes()))
        }
        None => None,
    };
    let mut headers = Vec::new();
    for line in text(args, "headers")
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
    {
        let h = parse_header(line).ok_or("headers: each as Name: value, on a line of its own")?;
        headers.push(h);
    }
    if headers.len() > 8 {
        return Err("headers: at most 8".into());
    }
    Ok(Call {
        op: op.to_owned(),
        deadline,
        method,
        path,
        body,
        headers,
    })
}

/// The address a request goes to: the service's own and the path after
/// it, without a second slash.
pub fn address(base: &str, path: &str) -> String {
    if path.is_empty() {
        return base.to_owned();
    }
    if path.starts_with('?') {
        return format!("{base}{path}");
    }
    format!("{}{path}", base.trim_end_matches('/'))
}

/// What the answer says, shortened, for a failure's reason.
fn said(body: &[u8]) -> String {
    let s = String::from_utf8_lossy(body);
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = s.chars().take(200).collect();
    if s.chars().count() > 200 {
        out.push('…');
    }
    out
}

/// A web service's requests, one at a time, at most [`PER_MINUTE`] a
/// minute.
pub async fn requester(
    id: String,
    base: String,
    secret_header: String,
    client: Arc<Client>,
    mut calls: mpsc::Receiver<Call>,
    notifier: Notifier,
) {
    let host = parse_url(&base).map(|u| u.host).unwrap_or_default();
    let mut recent: std::collections::VecDeque<Instant> = std::collections::VecDeque::new();
    while let Some(c) = calls.recv().await {
        let now = Instant::now();
        while recent
            .front()
            .is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60))
        {
            recent.pop_front();
        }
        if recent.len() >= PER_MINUTE {
            notifier.operation(
                Operation::new(&c.op, OpState::Failed)
                    .error(format!("at most {PER_MINUTE} requests a minute go to {host}")),
            );
            continue;
        }
        let left = c.deadline.saturating_duration_since(now);
        if left < Duration::from_millis(500) {
            notifier.operation(Operation::new(&c.op, OpState::Failed).error("its deadline had passed"));
            continue;
        }
        recent.push_back(now);
        let mut req = Request::new(c.method.clone(), address(&base, &c.path), LIMIT)
            .private()
            .accept("*/*")
            .timeout(left.min(LONGEST));
        if let Some((ct, b)) = c.body.clone() {
            req = req.body(ct, b);
        }
        for (n, v) in &c.headers {
            req = req.header(n.clone(), v.clone());
        }
        if let Some((n, v)) = parse_header(&secret_header) {
            req = req.header(n, v);
        }
        let started = Instant::now();
        let op = match client.send(&req).await {
            Ok(r) => {
                notifier.value(
                    &id,
                    "main",
                    CAPABILITY,
                    "last_status",
                    Data::Number(f64::from(r.status)),
                );
                let took = started.elapsed().as_secs_f64();
                if (200..300).contains(&r.status) {
                    let body: String = String::from_utf8_lossy(&r.body)
                        .chars()
                        .take(MAX_RESULT)
                        .collect();
                    Operation::new(&c.op, OpState::Confirmed)
                        .evidence(format!("{host} answered {} in {took:.1} s", r.status))
                        .result("status", Data::Number(f64::from(r.status)))
                        .result("body", Data::Text(body))
                } else {
                    let s = said(&r.body);
                    let why = if s.is_empty() {
                        format!("{host} answered {}", r.status)
                    } else {
                        format!("{host} answered {}: {s}", r.status)
                    };
                    Operation::new(&c.op, OpState::Failed).error(why)
                }
            }
            Err(e) => Operation::new(&c.op, OpState::Failed).error(format!("{host} cannot be reached: {e}")),
        };
        notifier.operation(op);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn args(list: &[(&str, &str)]) -> BTreeMap<String, Data> {
        list.iter()
            .map(|(k, v)| ((*k).to_owned(), Data::Text((*v).to_owned())))
            .collect()
    }

    #[test]
    fn a_request_from_its_arguments() {
        let at = Instant::now() + Duration::from_secs(10);
        let c = call_from(
            "op_1",
            at,
            &args(&[
                ("method", "post"),
                ("path", "/rooms/1"),
                ("body", "{}"),
                ("headers", "X-A: b\nX-C: d"),
            ]),
        )
        .unwrap();
        assert_eq!(c.method, Method::POST);
        assert_eq!(c.body.unwrap().0, "application/json");
        assert_eq!(c.headers.len(), 2);
        for bad in [
            vec![("method", "trace")],
            vec![("method", "get"), ("path", "rooms")],
            vec![("method", "get"), ("path", "/a/../b")],
            vec![("method", "get"), ("headers", "Host: x")],
            vec![("method", "get"), ("url", "https://elsewhere")],
        ] {
            assert!(call_from("op", at, &args(&bad)).is_err(), "{bad:?}");
        }
        assert_eq!(
            address("https://api.example.com/v1/", "/rooms"),
            "https://api.example.com/v1/rooms"
        );
        assert_eq!(
            address("https://api.example.com/v1", "?a=1"),
            "https://api.example.com/v1?a=1"
        );
        assert_eq!(address("https://api.example.com", ""), "https://api.example.com");
    }
}
