//! A web request out, for anything with a webhook (Discord, Gotify, a
//! home's own service): a POST with the message as plain text or JSON,
//! or a GET whose address carries it (`{title}` and `{text}` in the address
//! are replaced, encoded). The address is a secret, and so is a secret
//! header (`Authorization: Bearer …`); another header goes as it is. Any
//! answer of 2xx counts as taken. Send only.

use homesm_base::time::now_ms;
use homesm_modkit::https::{Client, Request, encode_component};
use serde_json::{Map, Value, json};

use crate::net::{SendError, Sent, from_status, said};
use crate::store::{BodyKind, Method};
use crate::text::{Buttons, Message, shorten};

const LIMIT: usize = 16 * 1024;
/// The longest address after `{title}` and `{text}` are put in.
const MAX_URL: usize = 8 * 1024;

pub struct Target<'a> {
    pub url: &'a str,
    pub method: Method,
    pub body: BodyKind,
    pub text_field: &'a str,
    pub title_field: Option<&'a str>,
    pub header: Option<&'a str>,
    pub secret_header: Option<&'a str>,
    pub max_length: usize,
}

/// `Name: value` as a header: a name of letters, digits and hyphens, a
/// value without line breaks.
pub fn parse_header(h: &str) -> Option<(String, String)> {
    let (n, v) = h.split_once(':')?;
    let (n, v) = (n.trim(), v.trim());
    let name_ok = !n.is_empty() && n.len() <= 64 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let banned = [
        "host",
        "content-length",
        "content-type",
        "connection",
        "transfer-encoding",
    ];
    (name_ok
        && !banned.contains(&n.to_ascii_lowercase().as_str())
        && !v.is_empty()
        && v.len() <= 1024
        && !v.contains(['\r', '\n']))
    .then(|| (n.to_ascii_lowercase(), v.to_owned()))
}

/// The request for a message.
pub fn request(t: &Target<'_>, m: &Message) -> Result<Request, String> {
    let text = shorten(&m.plain(Buttons::Written), t.max_length);
    let mut req = match t.method {
        Method::Get => {
            let only_text = shorten(&m.text, t.max_length);
            let url = t
                .url
                .replace(
                    "{title}",
                    &encode_component(m.title_shown().as_deref().unwrap_or_default()),
                )
                .replace("{text}", &encode_component(&only_text));
            if url.len() > MAX_URL {
                return Err("the address with the message in it is too long".into());
            }
            Request::get(url, LIMIT)
        }
        Method::Post => {
            let r = Request::post(t.url, LIMIT);
            match t.body {
                BodyKind::Text => r.body("text/plain; charset=utf-8", text.into_bytes()),
                BodyKind::Json => {
                    let mut o = Map::new();
                    match (t.title_field, m.title_shown()) {
                        (Some(f), Some(title)) => {
                            o.insert(f.to_owned(), json!(title));
                            let body = shorten(
                                &Message {
                                    title: None,
                                    importance: crate::text::Importance::Normal,
                                    ..m.clone()
                                }
                                .plain(Buttons::Written),
                                t.max_length,
                            );
                            o.insert(t.text_field.to_owned(), json!(body));
                        }
                        _ => {
                            o.insert(t.text_field.to_owned(), json!(text));
                        }
                    }
                    r.json(&Value::Object(o))
                }
            }
        }
    };
    req = req.private().accept("*/*");
    for h in [t.header, t.secret_header].into_iter().flatten() {
        let (n, v) = parse_header(h).ok_or_else(|| "a header cannot be read".to_owned())?;
        req = req.header(n, v);
    }
    Ok(req)
}

pub async fn send(client: &Client, t: &Target<'_>, m: &Message) -> Result<Sent, SendError> {
    let req = request(t, m).map_err(SendError::Refused)?;
    let host = homesm_modkit::https::parse_url(&req.url)
        .map(|u| u.host)
        .unwrap_or_default();
    let r = client
        .send(&req)
        .await
        .map_err(|e| SendError::retry(format!("the address cannot be reached: {e}")))?;
    if (200..300).contains(&r.status) {
        Ok(Sent::new(
            None,
            format!("{host} took the message (HTTP {})", r.status),
        ))
    } else {
        Err(from_status(&host, &r, Some(said(&r.body)), now_ms()))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::collections::BTreeMap;

    fn message() -> Message {
        let mut args = BTreeMap::new();
        for (k, v) in [
            ("text", "Door open"),
            ("title", "Hall & door"),
            ("button_1", "OK"),
        ] {
            args.insert(k.to_owned(), homesm_base::Data::Text(v.to_owned()));
        }
        Message::from_args(&args).unwrap()
    }

    #[test]
    fn requests_for_each_way() {
        let mut t = Target {
            url: "https://discord.com/api/webhooks/1/SECRET",
            method: Method::Post,
            body: BodyKind::Json,
            text_field: "content",
            title_field: None,
            header: Some("X-Tags: house"),
            secret_header: Some("Authorization: Bearer SECRET2"),
            max_length: 2000,
        };
        let r = request(&t, &message()).unwrap();
        let body: Value = serde_json::from_slice(&r.body.as_ref().unwrap().1).unwrap();
        assert_eq!(body, json!({ "content": "Hall & door\nDoor open\n\n[OK]" }));
        assert_eq!(
            r.headers,
            [
                ("x-tags".to_owned(), "house".to_owned()),
                ("authorization".to_owned(), "Bearer SECRET2".to_owned())
            ]
        );
        assert!(!format!("{r:?}").contains("SECRET"));
        t.title_field = Some("title");
        t.text_field = "message";
        let r = request(&t, &message()).unwrap();
        let body: Value = serde_json::from_slice(&r.body.as_ref().unwrap().1).unwrap();
        assert_eq!(
            body,
            json!({ "title": "Hall & door", "message": "Door open\n\n[OK]" })
        );
        t.body = BodyKind::Text;
        let r = request(&t, &message()).unwrap();
        assert_eq!(r.body.as_ref().unwrap().0, "text/plain; charset=utf-8");
        t.method = Method::Get;
        t.url = "http://192.168.1.5/notify?t={title}&m={text}";
        let r = request(&t, &message()).unwrap();
        assert_eq!(
            r.url,
            "http://192.168.1.5/notify?t=Hall%20%26%20door&m=Door%20open"
        );
        assert!(parse_header("Content-Type: x").is_none());
        assert!(parse_header("Bad Name: x").is_none());
        assert!(parse_header("X-A: b\r\nX-B: c").is_none());
    }
}
