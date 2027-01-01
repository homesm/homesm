//! A message as the core sends it (`messaging.send`), and how it is written
//! for each service: the title marked when the message is important, the
//! buttons written out where a service shows none, the text cut to what the
//! service takes.

use std::collections::BTreeMap;

use homesm_base::Data;

/// The longest text, title, label and reference, as the catalogue says.
pub const MAX_TEXT: usize = 4000;
pub const MAX_TITLE: usize = 200;
pub const MAX_LABEL: usize = 40;
pub const MAX_REFERENCE: usize = 60;
/// The longest address of a picture.
pub const MAX_PICTURE_ADDRESS: usize = 300;
/// What marks an important message's title, the same in every language.
const IMPORTANT: &str = "\u{26a0}\u{fe0f} ";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Importance {
    Low,
    Normal,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub title: Option<String>,
    pub text: String,
    pub importance: Importance,
    /// The buttons' labels, at most three.
    pub buttons: Vec<String>,
    /// Given back with an answer; may be empty.
    pub reference: String,
    /// The address of a still picture on this machine, to attach where the
    /// service can.
    pub picture: Option<String>,
}

/// Whether an address is one a picture is fetched from: plain HTTP on this
/// machine (a camera module's), so that a message cannot make the module
/// fetch anything elsewhere.
pub fn local_picture(a: &str) -> bool {
    a.len() <= MAX_PICTURE_ADDRESS
        && !a.contains(char::is_whitespace)
        && homesm_modkit::https::parse_url(a).is_ok_and(|u| {
            !u.tls
                && u.host
                    .parse::<std::net::Ipv4Addr>()
                    .is_ok_and(|h| h.is_loopback())
        })
}

fn too_long(name: &str, max: usize) -> String {
    format!("{name} is longer than {max} characters")
}

impl Message {
    /// Reads the arguments of `send`.
    pub fn from_args(args: &BTreeMap<String, Data>) -> Result<Message, String> {
        let text_of = |k: &str| {
            args.get(k)
                .and_then(Data::as_str)
                .map(str::trim)
                .unwrap_or_default()
        };
        let text = text_of("text");
        if text.is_empty() {
            return Err("the message has no text".into());
        }
        if text.chars().count() > MAX_TEXT {
            return Err(too_long("the text", MAX_TEXT));
        }
        let title = Some(text_of("title")).filter(|t| !t.is_empty());
        if title.is_some_and(|t| t.chars().count() > MAX_TITLE) {
            return Err(too_long("the title", MAX_TITLE));
        }
        let importance = match text_of("importance") {
            "" | "normal" => Importance::Normal,
            "low" => Importance::Low,
            "high" => Importance::High,
            other => return Err(format!("{other} is not an importance: low, normal or high")),
        };
        let mut buttons = Vec::new();
        for k in ["button_1", "button_2", "button_3"] {
            let b = text_of(k);
            if b.chars().count() > MAX_LABEL {
                return Err(too_long(k, MAX_LABEL));
            }
            if !b.is_empty() {
                buttons.push(b.to_owned());
            }
        }
        let reference = text_of("reference");
        if reference.chars().count() > MAX_REFERENCE {
            return Err(too_long("the reference", MAX_REFERENCE));
        }
        let picture = Some(text_of("picture")).filter(|p| !p.is_empty());
        if picture.is_some_and(|p| !local_picture(p)) {
            return Err("a picture's address must be http://127.0.0.1 on this machine".into());
        }
        Ok(Message {
            title: title.map(str::to_owned),
            text: text.to_owned(),
            importance,
            buttons,
            reference: reference.to_owned(),
            picture: picture.map(str::to_owned),
        })
    }

    /// The title as shown: marked when the message is important.
    pub fn title_shown(&self) -> Option<String> {
        match (&self.title, self.importance) {
            (Some(t), Importance::High) => Some(format!("{IMPORTANT}{t}")),
            (Some(t), _) => Some(t.clone()),
            (None, Importance::High) => Some(IMPORTANT.trim_end().to_owned()),
            (None, _) => None,
        }
    }

    /// The buttons written out: numbered where a reply in words answers
    /// (`[1] Yes  [2] No`), else in brackets (`[Yes] [No]`).
    pub fn buttons_written(&self, numbered: bool) -> Option<String> {
        if self.buttons.is_empty() {
            return None;
        }
        let parts: Vec<String> = self
            .buttons
            .iter()
            .enumerate()
            .map(|(i, b)| {
                if numbered {
                    format!("[{}] {b}", i + 1)
                } else {
                    format!("[{b}]")
                }
            })
            .collect();
        Some(parts.join("  "))
    }

    /// The whole message as plain text: the title, the text, and the
    /// buttons written out.
    pub fn plain(&self, buttons: Buttons) -> String {
        let mut out = String::new();
        if let Some(t) = self.title_shown() {
            out.push_str(&t);
            out.push('\n');
        }
        out.push_str(&self.text);
        let written = match buttons {
            Buttons::Numbered => self.buttons_written(true),
            Buttons::Written => self.buttons_written(false),
        };
        if let Some(w) = written {
            out.push_str("\n\n");
            out.push_str(&w);
        }
        out
    }
}

/// How a service without buttons of its own writes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Buttons {
    /// Written out, numbered: a reply with the number answers.
    Numbered,
    /// Written out: nothing answers.
    Written,
}

/// At most `max` characters, with an ellipsis where it was cut.
pub fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// At most `max` bytes of UTF-8, cut between characters, with an ellipsis
/// where it was cut (ntfy counts a message's length in bytes).
pub fn shorten_bytes(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let room = max.saturating_sub('…'.len_utf8());
    let mut end = 0;
    for (i, c) in s.char_indices() {
        if i + c.len_utf8() > room {
            break;
        }
        end = i + c.len_utf8();
    }
    let mut out = s[..end].to_owned();
    out.push('…');
    out
}

/// Text for HTML (Telegram's, Matrix's formatted body).
pub fn html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

/// Which button a reply in words means: its number (`1`, `2`, `3`) or its
/// label, in any case; 0 when it is none of them.
pub fn button_of_reply(reply: &str, buttons: &[String]) -> usize {
    let r = reply.trim().trim_end_matches(['.', '!']).trim();
    if let Ok(n) = r.parse::<usize>()
        && (1..=buttons.len()).contains(&n)
    {
        return n;
    }
    let lower = r.to_lowercase();
    buttons
        .iter()
        .position(|b| b.to_lowercase() == lower)
        .map_or(0, |i| i + 1)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn args(pairs: &[(&str, &str)]) -> BTreeMap<String, Data> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), Data::Text((*v).to_owned())))
            .collect()
    }

    #[test]
    fn a_message_from_its_arguments() {
        let m = Message::from_args(&args(&[
            ("text", " The washing is done. "),
            ("title", "Washing"),
            ("importance", "high"),
            ("button_1", "Done"),
            ("button_3", "Later"),
            ("reference", "n_abc"),
        ]))
        .unwrap();
        assert_eq!(m.text, "The washing is done.");
        assert_eq!(m.buttons, ["Done", "Later"]);
        assert_eq!(m.title_shown().unwrap(), "\u{26a0}\u{fe0f} Washing");
        assert_eq!(
            m.plain(Buttons::Numbered),
            "\u{26a0}\u{fe0f} Washing\nThe washing is done.\n\n[1] Done  [2] Later"
        );
        assert_eq!(m.plain(Buttons::Written).lines().last(), Some("[Done]  [Later]"));
        assert!(Message::from_args(&args(&[("text", "  ")])).is_err());
        assert!(Message::from_args(&args(&[("text", "x"), ("importance", "urgent")])).is_err());
        assert!(Message::from_args(&args(&[("text", &"x".repeat(4001))])).is_err());
        let m = Message::from_args(&args(&[("text", "x")])).unwrap();
        assert_eq!((m.importance, m.title_shown()), (Importance::Normal, None));
        assert_eq!(m.picture, None);
        let address = "http://127.0.0.1:41873/p/q3vk7m2x9c4h8n1t6w5z0b3f7j2r9d4s.jpg";
        let m = Message::from_args(&args(&[("text", "x"), ("picture", address)])).unwrap();
        assert_eq!(m.picture.as_deref(), Some(address));
        for elsewhere in [
            "https://127.0.0.1:41873/p/a.jpg",
            "http://192.168.1.20/p/a.jpg",
            "http://example.org/p/a.jpg",
            "file:///etc/passwd",
            "http://127.0.0.1:41873/p/a b.jpg",
        ] {
            assert!(
                Message::from_args(&args(&[("text", "x"), ("picture", elsewhere)])).is_err(),
                "{elsewhere}"
            );
        }
    }

    #[test]
    fn replies_in_words() {
        let b = vec!["Yes".to_owned(), "Remind me later".to_owned()];
        assert_eq!(button_of_reply("2", &b), 2);
        assert_eq!(button_of_reply(" yes! ", &b), 1);
        assert_eq!(button_of_reply("Remind me later.", &b), 2);
        assert_eq!(button_of_reply("3", &b), 0);
        assert_eq!(button_of_reply("maybe", &b), 0);
        assert_eq!(html("a<b & \"c\">"), "a&lt;b &amp; &quot;c&quot;&gt;");
        assert_eq!(shorten("abcdef", 4), "abc…");
        assert_eq!(shorten_bytes("abcdef", 6), "abcdef");
        assert_eq!(shorten_bytes("abcdefg", 6), "abc…");
        let cut = shorten_bytes(&"ž".repeat(10), 9);
        assert_eq!(cut, "žžž…");
        assert!(cut.len() <= 9);
    }
}
