//! ntfy (docs.ntfy.sh): push notifications to phones through ntfy.sh or a
//! server of the person's own. A message is published as JSON to the
//! server's root: the topic, the text, the title, a priority from the
//! importance, tags, and the buttons as ntfy's `http` actions. A message
//! with a picture is the picture itself, sent with `PUT` to the topic, its
//! text, title, priority, tags and actions in headers.
//!
//! **Answers without a public address.** Each button is an `http` action
//! that the ntfy app sends when it is tapped: a POST to a second, private
//! reply topic on the same server, whose body is the message's key and the
//! button's number (`<key>|<n>`). The module listens to the reply topics
//! with ntfy's JSON stream (`GET /<topics>/json`): one request held open,
//! one JSON object a line, a keepalive every 45 s. When it ends or breaks it
//! is opened again after an exact pause, and asks for what was published
//! since the last line it read (`since=`), so that an answer given while it
//! was closed is not lost.

use std::sync::Arc;
use std::time::Duration;

use base64::prelude::{BASE64_STANDARD, Engine};
use homesm_base::time::now_ms;
use homesm_modkit::https::{Client, Request, Response, Streaming};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::net::{REFUSED_RETRY_S, SendError, Sent, asked_pause, from_status, listen_pause, said};
use crate::text::{Importance, Message, shorten_bytes};
use crate::{Heard, Incoming, Listener};

pub const SERVER: &str = "https://ntfy.sh";
/// ntfy's longest message, in bytes: a longer one becomes an attachment.
pub const MAX_BYTES: usize = 4096;
/// A topic's name: letters, digits, `-` and `_`, at most 64.
pub const MAX_TOPIC: usize = 64;
/// Tags a channel gives every message, and the longest.
pub const MAX_TAGS: usize = 5;
const MAX_TAG: usize = 32;
const LIMIT: usize = 16 * 1024;
/// An ntfy server sends a keepalive every 45 s (its default): a stream
/// that sends nothing for twice as long is taken as broken.
pub const SILENCE: Duration = Duration::from_secs(90);
/// The longest line of the stream taken.
pub const MAX_LINE: usize = 16 * 1024;
/// A stream that was open at least this long starts the pauses anew when it
/// breaks.
const WORKED: Duration = Duration::from_secs(60);
/// The random part of a message's key, which its answers carry.
const KEY_LEN: usize = 16;

/// Whether a topic's name is one ntfy takes.
pub fn valid_topic(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= MAX_TOPIC
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Whether a tag is one a channel may give: an emoji's short name (`house`,
/// `+1`) or a word.
pub fn valid_tag(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= MAX_TAG
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'+'))
}

/// A long random topic's name, which nobody guesses: 120 random bits.
pub fn new_topic() -> String {
    format!("homesm_{}", homesm_base::ids::random(24))
}

/// The `Authorization` header for a login: an access token, or a user name
/// and password; none without either.
pub fn auth(token: &str, user: &str, password: &str) -> Option<String> {
    if !token.is_empty() {
        Some(format!("Bearer {token}"))
    } else if !user.is_empty() {
        Some(format!(
            "Basic {}",
            BASE64_STANDARD.encode(format!("{user}:{password}"))
        ))
    } else {
        None
    }
}

/// ntfy's priority (1 to 5) for an importance: low is silent (2), normal
/// the default (3), important the highest (5).
pub fn priority(i: Importance) -> u8 {
    match i {
        Importance::Low => 2,
        Importance::Normal => 3,
        Importance::High => 5,
    }
}

/// Where a channel's messages go.
pub struct Target<'a> {
    /// The server's address, without a `/` at the end.
    pub server: &'a str,
    pub topic: &'a str,
    /// The reply topic, when the buttons are answered.
    pub reply: Option<&'a str>,
    /// The `Authorization` header, for a protected topic.
    pub auth: Option<&'a str>,
    pub tags: &'a [String],
}

/// The JSON a message is published with. `key` goes with each button's
/// answer, so that an answer names the message it is for.
pub fn publish_body(t: &Target<'_>, m: &Message, key: &str) -> Value {
    let mut tags: Vec<Value> = t.tags.iter().map(|s| json!(s)).collect();
    if m.importance == Importance::High {
        // Shown as ⚠️ before the title.
        tags.insert(0, json!("warning"));
    }
    let actions = t.reply.filter(|_| !m.buttons.is_empty());
    let text = match (actions, m.buttons_written(false)) {
        (None, Some(w)) => format!(
            "{}\n\n{w}",
            shorten_bytes(&m.text, MAX_BYTES.saturating_sub(w.len() + 2))
        ),
        _ => shorten_bytes(&m.text, MAX_BYTES),
    };
    let mut body = json!({
        "topic": t.topic,
        "message": text,
        "priority": priority(m.importance),
    });
    if let Some(title) = &m.title {
        body["title"] = json!(title);
    }
    if !tags.is_empty() {
        body["tags"] = Value::Array(tags);
    }
    if let Some(reply) = actions {
        let url = format!("{}/{reply}", t.server);
        let list: Vec<Value> = m
            .buttons
            .iter()
            .enumerate()
            .map(|(i, b)| {
                json!({ "action": "http", "label": b, "url": url, "method": "POST",
                        "body": format!("{key}|{}", i + 1), "clear": true })
            })
            .collect();
        body["actions"] = Value::Array(list);
    }
    body
}

/// What ntfy said about a request it refused.
fn detail(r: &Response) -> String {
    r.json()
        .and_then(|v| v["error"].as_str().map(str::to_owned))
        .unwrap_or_else(|| said(&r.body))
}

fn send_error(r: &Response) -> SendError {
    let d = detail(r);
    if r.status == 429 {
        // ntfy gives a visitor one request every 5 s once its 60 are spent.
        return SendError::Retry {
            after_ms: r.retry_after_ms(now_ms()).or(Some(5000)),
            why: format!("ntfy asks to wait (too many requests): {d}"),
        };
    }
    from_status("ntfy", r, Some(d), now_ms())
}

fn with_auth(req: Request, auth: Option<&str>) -> Request {
    match auth {
        Some(a) => req.header("authorization", a),
        None => req,
    }
}

/// A header's value: as it is when it is plain ASCII on one line, else in
/// encoded words of at most 45 bytes of UTF-8 each (RFC 2047), which ntfy
/// reads.
pub fn header_text(s: &str) -> String {
    if s.bytes().all(|b| (b' '..=b'~').contains(&b)) {
        return s.to_owned();
    }
    let mut words = Vec::new();
    let mut chunk = String::new();
    for c in s.chars() {
        if chunk.len() + c.len_utf8() > 45 {
            words.push(format!("=?UTF-8?B?{}?=", BASE64_STANDARD.encode(&chunk)));
            chunk.clear();
        }
        chunk.push(c);
    }
    if !chunk.is_empty() {
        words.push(format!("=?UTF-8?B?{}?=", BASE64_STANDARD.encode(&chunk)));
    }
    words.join(" ")
}

/// A value in ntfy's simple format of actions, quoted where it holds a
/// comma or a semicolon.
fn action_value(s: &str) -> String {
    if !s.contains([',', ';', '"', '\'']) {
        s.to_owned()
    } else if !s.contains('"') {
        format!("\"{s}\"")
    } else if !s.contains('\'') {
        format!("'{s}'")
    } else {
        format!("\"{}\"", s.replace('"', "'"))
    }
}

/// The headers that publish a picture with the message: the same as the
/// JSON's fields (`publish_body`), the actions in ntfy's simple format.
pub fn picture_headers(t: &Target<'_>, m: &Message, key: &str) -> Vec<(&'static str, String)> {
    let b = publish_body(t, m, key);
    let mut h = vec![
        ("x-filename", "picture.jpg".to_owned()),
        (
            "x-message",
            header_text(b["message"].as_str().unwrap_or_default()),
        ),
        ("x-priority", b["priority"].to_string()),
    ];
    if let Some(title) = b["title"].as_str() {
        h.push(("x-title", header_text(title)));
    }
    if let Some(tags) = b["tags"].as_array() {
        let list: Vec<&str> = tags.iter().filter_map(Value::as_str).collect();
        h.push(("x-tags", list.join(",")));
    }
    if let Some(actions) = b["actions"].as_array() {
        let list: Vec<String> = actions
            .iter()
            .map(|a| {
                format!(
                    "http, {}, {}, method=POST, body={}, clear=true",
                    action_value(a["label"].as_str().unwrap_or_default()),
                    a["url"].as_str().unwrap_or_default(),
                    a["body"].as_str().unwrap_or_default()
                )
            })
            .collect();
        h.push(("x-actions", header_text(&list.join("; "))));
    }
    h
}

/// Publishes a message, with its picture when it has one. Its key is the
/// `Sent`'s when its buttons can be answered. A server that refuses the
/// picture (one without attachments) gets the message without it.
pub async fn send(
    client: &Client,
    t: &Target<'_>,
    m: &Message,
    picture: Option<&[u8]>,
) -> Result<Sent, SendError> {
    let mut note = String::new();
    if let Some(jpeg) = picture {
        let key = homesm_base::ids::random(KEY_LEN);
        let mut req = Request::put(format!("{}/{}", t.server, t.topic), LIMIT)
            .private()
            .body("image/jpeg", jpeg.to_vec());
        for (name, value) in picture_headers(t, m, &key) {
            req = req.header(name, value);
        }
        let r = client
            .send(&with_auth(req, t.auth))
            .await
            .map_err(|e| SendError::retry(format!("ntfy cannot be reached: {e}")))?;
        if r.status == 200 {
            let answered = t.reply.is_some() && !m.buttons.is_empty();
            return Ok(Sent::new(
                answered.then_some(key),
                "ntfy took the message with its picture",
            ));
        }
        match send_error(&r) {
            SendError::Refused(why) => note = format!("; it refused its picture: {why}"),
            e => return Err(e),
        }
    }
    let key = homesm_base::ids::random(KEY_LEN);
    let req = with_auth(
        Request::post(format!("{}/", t.server), LIMIT).json(&publish_body(t, m, &key)),
        t.auth,
    );
    let r = client
        .send(&req)
        .await
        .map_err(|e| SendError::retry(format!("ntfy cannot be reached: {e}")))?;
    if r.status == 200 {
        let answered = t.reply.is_some() && !m.buttons.is_empty();
        return Ok(Sent::new(
            answered.then_some(key),
            format!("ntfy took the message{note}"),
        ));
    }
    Err(send_error(&r))
}

/// Publishes a plain text to a topic, as a button's action does: the
/// set-up's check that the reply topic takes answers without a login.
pub async fn publish_plain(client: &Client, server: &str, topic: &str, text: &str) -> Result<(), String> {
    let req = Request::post(format!("{server}/{topic}"), LIMIT)
        .private()
        .body("text/plain; charset=utf-8", text.as_bytes().to_vec());
    let r = client
        .send(&req)
        .await
        .map_err(|e| format!("ntfy cannot be reached: {e}"))?;
    if r.status == 200 {
        Ok(())
    } else {
        Err(format!("HTTP {}: {}", r.status, detail(&r)))
    }
}

/// Whether the login may read a topic: its latest message, at once.
pub async fn can_read(client: &Client, server: &str, topic: &str, auth: Option<&str>) -> Result<(), String> {
    let req = with_auth(
        Request::get(format!("{server}/{topic}/json?poll=1&since=latest"), 64 * 1024).private(),
        auth,
    );
    let r = client
        .send(&req)
        .await
        .map_err(|e| format!("ntfy cannot be reached: {e}"))?;
    if r.status == 200 {
        Ok(())
    } else {
        Err(format!("HTTP {}: {}", r.status, detail(&r)))
    }
}

/// An answer heard on a reply topic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub topic: String,
    pub key: String,
    pub button: usize,
}

/// A line of the stream, as the module uses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// The stream is open.
    Open,
    Answer(Answer),
    /// A keepalive, or a message that is no answer.
    Other,
}

/// Reads a line: the server's time it carries, and what it is.
pub fn read_line(line: &[u8]) -> (Option<i64>, Line) {
    let Ok(v) = serde_json::from_slice::<Value>(line) else {
        return (None, Line::Other);
    };
    let time = v["time"].as_i64();
    let line = match v["event"].as_str() {
        Some("open") => Line::Open,
        Some("message") => match (v["topic"].as_str(), v["message"].as_str().and_then(parse_answer)) {
            (Some(topic), Some((key, button))) => Line::Answer(Answer {
                topic: topic.to_owned(),
                key,
                button,
            }),
            _ => Line::Other,
        },
        _ => Line::Other,
    };
    (time, line)
}

/// A button's answer: the message's key and the button's number.
pub fn parse_answer(body: &str) -> Option<(String, usize)> {
    let (key, n) = body.trim().split_once('|')?;
    let n: usize = n.parse().ok()?;
    let key_ok = key.len() == KEY_LEN && key.bytes().all(|b| b.is_ascii_alphanumeric());
    (key_ok && (1..=3).contains(&n)).then(|| (key.to_owned(), n))
}

/// How a stream ended.
enum End {
    /// It was open, then ended or broke, after being open this long.
    Broke(String, Duration),
    /// The login is refused.
    Refused(String),
    /// No connection, an error, too many requests.
    Again(Option<i64>, String),
}

/// What a refusal's body says, read for at most 5 s.
async fn refusal(s: &mut Streaming) -> String {
    match tokio::time::timeout(Duration::from_secs(5), s.next()).await {
        Ok(Some(Ok(b))) => {
            let r = Response {
                status: s.status,
                headers: Vec::new(),
                body: b,
            };
            detail(&r)
        }
        _ => String::new(),
    }
}

/// Listens to reply topics on one server with one login, for as long as
/// the module wants: one stream held open, opened again after 2, 5, 15,
/// 30 and 60 s and then every 5 minutes while it fails, after 6 hours when
/// the login is refused.
pub async fn listen(
    client: Arc<Client>,
    server: String,
    auth: Option<String>,
    topics: Vec<String>,
    key: String,
    tx: mpsc::Sender<Incoming>,
) {
    let mut since: Option<i64> = None;
    let mut failures = 0usize;
    // Whether a problem was said: the next open says that it works.
    let mut said_problem = true;
    loop {
        let end = stream(
            &client,
            &server,
            auth.as_deref(),
            &topics,
            &mut since,
            &key,
            &tx,
            &mut said_problem,
        )
        .await;
        let (pause, problem) = match end {
            End::Broke(why, open_for) => {
                failures = if open_for >= WORKED { 1 } else { failures + 1 };
                tracing::info!(
                    "{key}: {why}; opened again in {} s",
                    listen_pause(failures).as_secs()
                );
                (listen_pause(failures), (failures >= 2).then_some(why))
            }
            End::Refused(p) => {
                failures += 1;
                (Duration::from_secs(REFUSED_RETRY_S), Some(p))
            }
            End::Again(after, p) => {
                failures += 1;
                (
                    after.map_or_else(|| listen_pause(failures), asked_pause),
                    (failures >= 2).then_some(p),
                )
            }
        };
        if let Some(p) = problem {
            said_problem = true;
            let _ = tx
                .send(Incoming::Listening {
                    key: key.clone(),
                    problem: Some(p),
                })
                .await;
        }
        tokio::time::sleep(pause).await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn stream(
    client: &Client,
    server: &str,
    auth: Option<&str>,
    topics: &[String],
    since: &mut Option<i64>,
    key: &str,
    tx: &mpsc::Sender<Incoming>,
    said_problem: &mut bool,
) -> End {
    let mut url = format!("{server}/{}/json", topics.join(","));
    if let Some(t) = since {
        url.push_str(&format!("?since={t}"));
    }
    let req = with_auth(
        Request::get(url, MAX_LINE)
            .private()
            .accept("application/x-ndjson"),
        auth,
    );
    let mut s = match client.stream(&req).await {
        Ok(s) => s,
        Err(e) => return End::Again(None, format!("ntfy cannot be reached: {e}")),
    };
    match s.status {
        200 => {}
        st @ (401 | 403) => {
            return End::Refused(format!(
                "ntfy refused the login for the reply topic (HTTP {st}: {}): give it the right to read the topic, or remove the channel and add it again",
                refusal(&mut s).await
            ));
        }
        429 => {
            return End::Again(
                s.head().retry_after_ms(now_ms()),
                format!("ntfy asks to wait (too many requests): {}", refusal(&mut s).await),
            );
        }
        st => {
            return End::Again(
                None,
                format!(
                    "ntfy answered with an error (HTTP {st}): {}",
                    refusal(&mut s).await
                ),
            );
        }
    }
    let opened = Instant::now();
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let chunk = match tokio::time::timeout(SILENCE, s.next()).await {
            Err(_) => {
                return End::Broke(
                    format!("ntfy sent nothing for {} s", SILENCE.as_secs()),
                    opened.elapsed(),
                );
            }
            Ok(None) => return End::Broke("ntfy ended the stream".into(), opened.elapsed()),
            Ok(Some(Err(e))) => return End::Broke(format!("the stream broke off: {e}"), opened.elapsed()),
            Ok(Some(Ok(c))) => c,
        };
        buf.extend_from_slice(&chunk);
        while let Some(i) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=i).collect();
            let (time, what) = read_line(&line);
            if let Some(t) = time {
                *since = Some(t);
            }
            match what {
                Line::Open => {
                    if *said_problem {
                        *said_problem = false;
                        let _ = tx
                            .send(Incoming::Listening {
                                key: key.to_owned(),
                                problem: None,
                            })
                            .await;
                    }
                }
                Line::Answer(a) => {
                    let _ = tx
                        .send(Incoming::Heard {
                            listener: Listener::Ntfy(key.to_owned()),
                            event: Heard::Ntfy(a),
                        })
                        .await;
                }
                Line::Other => {}
            }
        }
        if buf.len() > MAX_LINE {
            return End::Broke(
                format!("a line of the stream was longer than {} KiB", MAX_LINE / 1024),
                opened.elapsed(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::collections::BTreeMap;

    fn message(pairs: &[(&str, &str)]) -> Message {
        let args: BTreeMap<String, homesm_base::Data> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), homesm_base::Data::Text((*v).to_owned())))
            .collect();
        Message::from_args(&args).unwrap()
    }

    #[test]
    fn a_message_with_buttons_as_actions() {
        let m = message(&[
            ("title", "Washing"),
            ("text", "Done. Hang it out?"),
            ("importance", "high"),
            ("button_1", "Yes"),
            ("button_2", "Later"),
            ("reference", "n_abc"),
        ]);
        let tags = vec!["house".to_owned()];
        let t = Target {
            server: "https://ntfy.example.org",
            topic: "homesm_topic",
            reply: Some("homesm_reply"),
            auth: Some("Bearer tk_x"),
            tags: &tags,
        };
        let b = publish_body(&t, &m, "k1k1k1k1k1k1k1k1");
        assert_eq!(b["topic"], "homesm_topic");
        assert_eq!(b["title"], "Washing", "the ⚠️ comes from the tag");
        assert_eq!(b["message"], "Done. Hang it out?");
        assert_eq!(b["priority"], 5);
        assert_eq!(b["tags"], json!(["warning", "house"]));
        assert_eq!(
            b["actions"][1],
            json!({"action": "http", "label": "Later", "url": "https://ntfy.example.org/homesm_reply",
                   "method": "POST", "body": "k1k1k1k1k1k1k1k1|2", "clear": true})
        );
        assert!(
            !b.to_string().contains("tk_x"),
            "the login never goes in a message"
        );
        assert_eq!(
            parse_answer("k1k1k1k1k1k1k1k1|2"),
            Some(("k1k1k1k1k1k1k1k1".into(), 2))
        );
        assert_eq!(parse_answer("k1k1k1k1k1k1k1k1|4"), None);
        assert_eq!(parse_answer("short|1"), None);
        assert_eq!(parse_answer("triggered"), None);

        // Without a reply topic the buttons are written out.
        let t = Target { reply: None, ..t };
        let b = publish_body(
            &t,
            &message(&[
                ("text", "Door open"),
                ("importance", "low"),
                ("button_1", "Close"),
            ]),
            "x",
        );
        assert_eq!(b["message"], "Door open\n\n[Close]");
        assert_eq!(b["priority"], 2);
        assert!(b.get("actions").is_none() && b.get("title").is_none());
        // ntfy counts bytes: a long text outside ASCII is cut to 4,096.
        let long = "ž".repeat(3000);
        let b = publish_body(&t, &message(&[("text", &long), ("button_1", "OK")]), "x");
        let text = b["message"].as_str().unwrap();
        assert!(
            text.len() <= MAX_BYTES && text.ends_with("…\n\n[OK]"),
            "{}",
            text.len()
        );
    }

    #[test]
    fn logins_topics_and_tags() {
        assert_eq!(auth("tk_abc", "", "").as_deref(), Some("Bearer tk_abc"));
        assert_eq!(auth("", "amy", "pw").as_deref(), Some("Basic YW15OnB3"));
        assert_eq!(auth("", "", ""), None);
        assert!(valid_topic("homesm_Ab-9") && !valid_topic("a b") && !valid_topic(&"a".repeat(65)));
        assert!(valid_tag("house") && valid_tag("+1") && !valid_tag("a,b") && !valid_tag(""));
        let t = new_topic();
        assert!(valid_topic(&t) && t.len() == 31 && t != new_topic());
    }

    #[test]
    fn lines_of_the_stream() {
        let open = br#"{"id":"a1","time":1783342811,"event":"open","topic":"r1,r2"}"#;
        assert_eq!(read_line(open), (Some(1783342811), Line::Open));
        let keep = br#"{"id":"a2","time":1783342856,"event":"keepalive","topic":"r1,r2"}"#;
        assert_eq!(read_line(keep), (Some(1783342856), Line::Other));
        let ans = br#"{"id":"a3","time":1783342860,"expires":1783386060,"event":"message","topic":"r2","message":"k1k1k1k1k1k1k1k1|1"}"#;
        assert_eq!(
            read_line(ans).1,
            Line::Answer(Answer {
                topic: "r2".into(),
                key: "k1k1k1k1k1k1k1k1".into(),
                button: 1
            })
        );
        let other = br#"{"id":"a4","time":1783342861,"event":"message","topic":"r2","message":"hello"}"#;
        assert_eq!(read_line(other).1, Line::Other);
        assert_eq!(read_line(b"not json"), (None, Line::Other));
    }

    #[test]
    fn a_picture_goes_with_its_message_in_headers() {
        assert_eq!(header_text("Front door"), "Front door");
        let h = header_text("Two\nlines");
        assert_eq!(h, format!("=?UTF-8?B?{}?=", BASE64_STANDARD.encode("Two\nlines")));
        let long = "ž".repeat(40);
        let encoded = header_text(&long);
        let words: Vec<&str> = encoded.split(' ').collect();
        assert_eq!(words.len(), 2, "45 bytes a word");
        assert!(words.iter().all(|w| w.len() <= 75), "{words:?}");
        assert_eq!(action_value("Done"), "Done");
        assert_eq!(action_value("Yes, open"), "\"Yes, open\"");
        assert_eq!(action_value("Say \"hi\"; go"), "'Say \"hi\"; go'");
        assert_eq!(action_value("It's \"a\", b"), "\"It's 'a', b\"");
        let tags = vec!["house".to_owned()];
        let t = Target {
            server: "https://ntfy.sh",
            topic: "homesm_t",
            reply: Some("homesm_r"),
            auth: None,
            tags: &tags,
        };
        let m = message(&[
            ("text", "At the door"),
            ("title", "Door"),
            ("importance", "high"),
            ("button_1", "Open"),
        ]);
        let h = picture_headers(&t, &m, "k1k1k1k1k1k1k1k1");
        let get = |n: &str| h.iter().find(|(k, _)| *k == n).map(|(_, v)| v.as_str());
        assert_eq!(get("x-filename"), Some("picture.jpg"));
        assert_eq!(get("x-message"), Some("At the door"));
        assert_eq!(get("x-title"), Some("Door"));
        assert_eq!(get("x-priority"), Some("5"));
        assert_eq!(get("x-tags"), Some("warning,house"));
        assert_eq!(
            get("x-actions"),
            Some("http, Open, https://ntfy.sh/homesm_r, method=POST, body=k1k1k1k1k1k1k1k1|1, clear=true")
        );
    }
}
