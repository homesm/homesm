//! Reading Home Connect's event stream: server-sent events (the WHATWG
//! `text/event-stream` format) with `event:`, `id:` and `data:` fields and a
//! blank line ending each message. `event` is the message's type
//! (`KEEP-ALIVE`, `STATUS`, `NOTIFY`, `EVENT`, `CONNECTED`, `DISCONNECTED`,
//! `PAIRED`, `DEPAIRED`), `id` the appliance it is about, `data` its JSON.

/// The most a message may hold, with the line being read: a longer one ends
/// the stream (the module connects again).
pub const MAX_MESSAGE: usize = 64 * 1024;

/// One message of the stream.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Message {
    pub event: String,
    pub id: String,
    pub data: String,
}

#[derive(Debug, Default)]
pub struct Reader {
    line: Vec<u8>,
    msg: Message,
    size: usize,
}

impl Reader {
    /// Reads `chunk` and adds each finished message to `out`.
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<Message>) -> Result<(), String> {
        for &b in chunk {
            if b != b'\n' {
                self.line.push(b);
                if self.line.len() + self.size > MAX_MESSAGE {
                    self.line.clear();
                    self.msg = Message::default();
                    self.size = 0;
                    return Err(format!("a message longer than {MAX_MESSAGE} bytes"));
                }
                continue;
            }
            if self.line.last() == Some(&b'\r') {
                self.line.pop();
            }
            let line = std::mem::take(&mut self.line);
            if line.is_empty() {
                let m = std::mem::take(&mut self.msg);
                self.size = 0;
                if !m.event.is_empty() || !m.data.is_empty() {
                    out.push(m);
                }
                continue;
            }
            let text = String::from_utf8_lossy(&line);
            let (field, value) = match text.find(':') {
                Some(0) => continue,
                Some(i) => (
                    &text[..i],
                    text[i + 1..].strip_prefix(' ').unwrap_or(&text[i + 1..]),
                ),
                None => (&text[..], ""),
            };
            self.size += value.len();
            match field {
                "event" => self.msg.event = value.trim().to_owned(),
                "id" => self.msg.id = value.trim().to_owned(),
                "data" => {
                    if !self.msg.data.is_empty() {
                        self.msg.data.push('\n');
                    }
                    self.msg.data.push_str(value);
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn messages_are_read_across_chunks() {
        let mut r = Reader::default();
        let mut out = Vec::new();
        r.push(
            b"event: KEEP-ALIVE\n\nevent: NOTIFY\r\ndata: {\"items\":",
            &mut out,
        )
        .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].event, "KEEP-ALIVE");
        r.push(
            b"[]}\nid: BOSCH-HCS01OVN1-7F930F92AD1403\n\n: a comment\n",
            &mut out,
        )
        .unwrap();
        assert_eq!(
            out[1],
            Message {
                event: "NOTIFY".into(),
                id: "BOSCH-HCS01OVN1-7F930F92AD1403".into(),
                data: "{\"items\":[]}".into()
            }
        );
    }

    #[test]
    fn a_message_too_long_is_refused() {
        let mut r = Reader::default();
        let mut out = Vec::new();
        assert!(r.push(&vec![b'x'; MAX_MESSAGE + 1], &mut out).is_err());
        r.push(b"\nevent: STATUS\ndata: {}\n\n", &mut out).unwrap();
        assert_eq!(out.len(), 1);
    }
}
