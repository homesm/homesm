//! Email by SMTP submission to the person's own mail server (RFC 6409),
//! with TLS from the first byte (port 465, RFC 8314) or STARTTLS (port 587,
//! RFC 3207), and its login (AUTH PLAIN, else LOGIN). Nothing goes out
//! unencrypted. Send only. The client is the module's own, about three
//! hundred lines: a message is plain text in UTF-8 (base64), its subject an
//! encoded word where it needs one (RFC 2047).

use base64::prelude::{BASE64_STANDARD, Engine};
use homesm_base::time::now_ms;
use homesm_modkit::https::Client;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use crate::net::{SendError, Sent};
use crate::store::Security;
use crate::text::{Buttons, Importance, Message, shorten};

/// A reply line's and a whole reply's limits.
const MAX_LINE: usize = 1000;
const MAX_REPLY_LINES: usize = 64;
/// The time a server has for each reply, and for the whole message.
const REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
pub const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
/// Recipients of one channel.
pub const MAX_TO: usize = 10;
/// What the module calls itself in EHLO: an address literal, which says
/// nothing about the home.
const EHLO: &str = "EHLO [127.0.0.1]";

pub struct Account<'a> {
    pub host: &'a str,
    pub port: u16,
    pub security: Security,
    pub user: &'a str,
    pub password: &'a str,
    pub from: &'a str,
    pub to: &'a [String],
}

/// An address as the module takes it: ASCII, one `@`, nothing that would
/// end a header or a command.
pub fn valid_address(a: &str) -> bool {
    let Some((local, domain)) = a.split_once('@') else {
        return false;
    };
    a.len() <= 254
        && !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains('@')
        && a.bytes().all(|b| {
            b.is_ascii_graphic() && !matches!(b, b'<' | b'>' | b',' | b';' | b'"' | b'(' | b')' | b'\\')
        })
}

/// A reply: its code and its text.
struct Reply {
    code: u16,
    lines: Vec<String>,
}

impl Reply {
    fn text(&self) -> String {
        shorten(&self.lines.join(" "), 200)
    }
}

async fn read_reply<S: AsyncRead + Unpin>(io: &mut BufReader<S>) -> Result<Reply, SendError> {
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        let n = tokio::time::timeout(
            REPLY_TIMEOUT,
            (&mut *io).take(MAX_LINE as u64).read_line(&mut line),
        )
        .await
        .map_err(|_| SendError::retry("the mail server did not answer in time"))?
        .map_err(|e| SendError::retry(format!("the connection to the mail server broke off: {e}")))?;
        if n == 0 {
            return Err(SendError::retry("the mail server closed the connection"));
        }
        let line = line.trim_end_matches(['\r', '\n']);
        let code: u16 = line
            .get(..3)
            .and_then(|c| c.parse().ok())
            .ok_or_else(|| SendError::retry("the mail server answered strangely"))?;
        let more = line.as_bytes().get(3) == Some(&b'-');
        lines.push(line.get(4..).unwrap_or_default().to_owned());
        if !more {
            return Ok(Reply { code, lines });
        }
        if lines.len() >= MAX_REPLY_LINES {
            return Err(SendError::retry("the mail server's answer is too long"));
        }
    }
}

async fn command<S: AsyncRead + AsyncWrite + Unpin>(
    io: &mut BufReader<S>,
    line: &str,
    want: u16,
    what: &str,
) -> Result<Reply, SendError> {
    io.write_all(format!("{line}\r\n").as_bytes())
        .await
        .map_err(|e| SendError::retry(format!("the connection to the mail server broke off: {e}")))?;
    io.flush().await.map_err(|e| SendError::retry(e.to_string()))?;
    let r = read_reply(io).await?;
    expect(r, want, what)
}

/// A reply of another code: 4xx is tried again, 5xx refused.
fn expect(r: Reply, want: u16, what: &str) -> Result<Reply, SendError> {
    if r.code == want || (want == 250 && r.code == 251) {
        return Ok(r);
    }
    let said = format!("the mail server refused {what}: {} {}", r.code, r.text());
    if r.code == 535 || r.code == 534 {
        return Err(SendError::Refused(format!(
            "the mail server did not accept the user name and password ({} {})",
            r.code,
            r.text()
        )));
    }
    if (400..500).contains(&r.code) {
        Err(SendError::retry(said))
    } else {
        Err(SendError::Refused(said))
    }
}

/// The extensions an EHLO answer lists, upper case.
fn extensions(r: &Reply) -> Vec<String> {
    r.lines.iter().skip(1).map(|l| l.to_ascii_uppercase()).collect()
}

async fn login<S: AsyncRead + AsyncWrite + Unpin>(
    io: &mut BufReader<S>,
    ext: &[String],
    a: &Account<'_>,
) -> Result<(), SendError> {
    if a.user.is_empty() {
        return Ok(());
    }
    let auth: Vec<&str> = ext
        .iter()
        .find_map(|e| e.strip_prefix("AUTH "))
        .map(|m| m.split_whitespace().collect())
        .unwrap_or_default();
    if auth.contains(&"PLAIN") {
        let token = BASE64_STANDARD.encode(format!("\0{}\0{}", a.user, a.password));
        command(io, &format!("AUTH PLAIN {token}"), 235, "the login").await?;
    } else if auth.contains(&"LOGIN") {
        command(io, "AUTH LOGIN", 334, "the login").await?;
        command(io, &BASE64_STANDARD.encode(a.user), 334, "the login").await?;
        command(io, &BASE64_STANDARD.encode(a.password), 235, "the login").await?;
    } else {
        return Err(SendError::Refused(
            "the mail server offers no login this module knows (PLAIN or LOGIN)".into(),
        ));
    }
    Ok(())
}

/// What happens after TLS: EHLO, the login, then the message if there is one.
async fn session<S: AsyncRead + AsyncWrite + Unpin>(
    io: &mut BufReader<S>,
    a: &Account<'_>,
    message: Option<&[u8]>,
) -> Result<(), SendError> {
    let ehlo = command(io, EHLO, 250, "the greeting").await?;
    login(io, &extensions(&ehlo), a).await?;
    if let Some(data) = message {
        command(io, &format!("MAIL FROM:<{}>", a.from), 250, "the sender").await?;
        for to in a.to {
            command(
                io,
                &format!("RCPT TO:<{to}>"),
                250,
                &format!("the recipient {to}"),
            )
            .await?;
        }
        command(io, "DATA", 354, "the message").await?;
        io.write_all(data)
            .await
            .map_err(|e| SendError::retry(format!("the connection to the mail server broke off: {e}")))?;
        command(io, ".", 250, "the message").await?;
    }
    let _ = command(io, "QUIT", 221, "the end").await;
    Ok(())
}

async fn run(client: &Client, a: &Account<'_>, message: Option<&[u8]>) -> Result<(), SendError> {
    let addr = format!("{}:{}", a.host, a.port);
    let tcp = tokio::time::timeout(homesm_modkit::https::CONNECT_TIMEOUT, TcpStream::connect(&addr))
        .await
        .map_err(|_| SendError::retry(format!("{} did not answer", a.host)))?
        .map_err(|e| SendError::retry(format!("{} cannot be reached: {e}", a.host)))?;
    let _ = tcp.set_nodelay(true);
    match a.security {
        Security::Tls => {
            let tls = client.secure(a.host, tcp).await.map_err(SendError::retry)?;
            let mut io = BufReader::new(tls);
            expect(read_reply(&mut io).await?, 220, "the connection")?;
            session(&mut io, a, message).await
        }
        Security::Starttls => {
            let mut io = BufReader::new(tcp);
            expect(read_reply(&mut io).await?, 220, "the connection")?;
            let ehlo = command(&mut io, EHLO, 250, "the greeting").await?;
            if !extensions(&ehlo).iter().any(|e| e == "STARTTLS") {
                return Err(SendError::Refused(
                    "the mail server offers no STARTTLS on this port: choose TLS (port 465), or the port for STARTTLS (587)"
                        .into(),
                ));
            }
            command(&mut io, "STARTTLS", 220, "STARTTLS").await?;
            if !io.buffer().is_empty() {
                return Err(SendError::Refused(
                    "the mail server sent more than it should before TLS".into(),
                ));
            }
            let tls = client
                .secure(a.host, io.into_inner())
                .await
                .map_err(SendError::retry)?;
            let mut io = BufReader::new(tls);
            session(&mut io, a, message).await
        }
    }
}

pub async fn send(
    client: &Client,
    a: &Account<'_>,
    m: &Message,
    picture: Option<&[u8]>,
) -> Result<Sent, SendError> {
    let data = mime(a.from, a.to, m, now_ms(), picture);
    tokio::time::timeout(TIMEOUT, run(client, a, Some(&data)))
        .await
        .map_err(|_| SendError::retry(format!("{} took too long", a.host)))??;
    let n = a.to.len();
    Ok(Sent::new(
        None,
        format!(
            "the mail server took the message{} for {n} recipient{}",
            if picture.is_some() {
                " with its picture"
            } else {
                ""
            },
            if n == 1 { "" } else { "s" }
        ),
    ))
}

/// A subject: as it is when ASCII, else encoded words of at most 45 bytes
/// of UTF-8 each, on folded lines.
fn subject(s: &str) -> String {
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
    words.join("\r\n ")
}

/// Base64 in lines of 76 characters, each ending with CRLF.
fn base64_lines(out: &mut String, data: &[u8]) {
    let encoded = BASE64_STANDARD.encode(data);
    out.reserve(encoded.len() + encoded.len() / 38 + 2);
    for chunk in encoded.as_bytes().chunks(76) {
        out.push_str(&String::from_utf8_lossy(chunk));
        out.push_str("\r\n");
    }
}

/// The message as it goes after DATA, ending with the line that holds
/// only a dot. With a picture it is `multipart/mixed`: the text, then the
/// JPEG shown in line (`picture.jpg`).
pub fn mime(from: &str, to: &[String], m: &Message, now: i64, picture: Option<&[u8]>) -> Vec<u8> {
    let first_line = m.text.lines().next().unwrap_or_default();
    let title = m.title_shown().unwrap_or_else(|| shorten(first_line, 78));
    let domain = from.split_once('@').map(|(_, d)| d).unwrap_or("homesm.invalid");
    let date = homesm_modkit::https::format_http_date(now).replace("GMT", "+0000");
    let mut h = vec![
        format!("Date: {date}"),
        format!("From: HomeSM <{from}>"),
        format!("To: {}", to.join(", ")),
        format!("Subject: {}", subject(&title)),
        format!("Message-ID: <{}.{}@{domain}>", now, homesm_base::ids::random(12)),
        "MIME-Version: 1.0".into(),
    ];
    let boundary = format!("homesm-{}", homesm_base::ids::random(24));
    let text_head = "Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64";
    if picture.is_some() {
        h.push(format!("Content-Type: multipart/mixed; boundary=\"{boundary}\""));
    } else {
        h.push(text_head.into());
    }
    h.push("Auto-Submitted: auto-generated".into());
    match m.importance {
        Importance::High => {
            h.push("Importance: high".into());
            h.push("X-Priority: 1".into());
        }
        Importance::Low => {
            h.push("Importance: low".into());
            h.push("X-Priority: 5".into());
        }
        Importance::Normal => {}
    }
    let body = m
        .plain(Buttons::Written)
        .replace("\r\n", "\n")
        .replace('\n', "\r\n");
    let mut out = h.join("\r\n");
    out.push_str("\r\n\r\n");
    if picture.is_some() {
        out.push_str(&format!("--{boundary}\r\n{text_head}\r\n\r\n"));
    }
    base64_lines(&mut out, body.as_bytes());
    // Lines beginning with a dot get another (RFC 5321, 4.5.2); none of
    // the lines above can, but the rule is kept.
    let stuffed: Vec<String> = out
        .split("\r\n")
        .map(|l| {
            if l.starts_with('.') {
                format!(".{l}")
            } else {
                l.to_owned()
            }
        })
        .collect();
    let mut out = stuffed.join("\r\n");
    // Base64 holds no dot: the picture's lines need no stuffing.
    if let Some(jpeg) = picture {
        out.push_str(&format!(
            "--{boundary}\r\nContent-Type: image/jpeg\r\nContent-Transfer-Encoding: base64\r\n\
             Content-Disposition: inline; filename=\"picture.jpg\"\r\n\r\n"
        ));
        base64_lines(&mut out, jpeg);
        out.push_str(&format!("--{boundary}--\r\n"));
    }
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn a_message_as_mime() {
        let mut args = BTreeMap::new();
        for (k, v) in [
            ("text", "Die Wäsche ist fertig.\nJetzt aufhängen?"),
            ("title", "Wäsche fertig"),
            ("importance", "high"),
            ("button_1", "Ja"),
        ] {
            args.insert(k.to_owned(), homesm_base::Data::Text(v.to_owned()));
        }
        let m = Message::from_args(&args).unwrap();
        let data = mime(
            "home@example.org",
            &["amy@example.org".into(), "bo@example.org".into()],
            &m,
            1_783_342_811_000,
            None,
        );
        let text = String::from_utf8(data).unwrap();
        assert!(text.starts_with("Date: "), "{text}");
        assert!(
            text.contains(
                "+0000\r\nFrom: HomeSM <home@example.org>\r\nTo: amy@example.org, bo@example.org\r\n"
            )
        );
        assert!(text.contains("Subject: =?UTF-8?B?"), "{text}");
        assert!(text.contains("@example.org>\r\nMIME-Version: 1.0\r\n"));
        assert!(text.contains("Importance: high\r\nX-Priority: 1\r\n\r\n"));
        let body: String = text.split("\r\n\r\n").nth(1).unwrap().split("\r\n").collect();
        let plain = String::from_utf8(BASE64_STANDARD.decode(body).unwrap()).unwrap();
        assert_eq!(
            plain,
            "\u{26a0}\u{fe0f} Wäsche fertig\r\nDie Wäsche ist fertig.\r\nJetzt aufhängen?\r\n\r\n[Ja]"
        );
        let subj = subject("Wäsche fertig");
        let decoded = subj
            .split("\r\n ")
            .map(|w| {
                let b = w.trim_start_matches("=?UTF-8?B?").trim_end_matches("?=");
                String::from_utf8(BASE64_STANDARD.decode(b).unwrap()).unwrap()
            })
            .collect::<String>();
        assert_eq!(decoded, "Wäsche fertig");
        assert_eq!(subject("Plain"), "Plain");
        assert!(valid_address("amy@example.org"));
        for bad in [
            "amy",
            "amy@",
            "@x.org",
            "a b@x.org",
            "a@x",
            "a>@x.org",
            "amy@x.org,bo@y.org",
            "aña@x.org",
        ] {
            assert!(!valid_address(bad), "{bad}");
        }
    }
}
