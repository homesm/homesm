//! Reading server-sent events (the WHATWG `text/event-stream` format), as
//! the bridge's event stream sends them: `id:` and `data:` lines, comments
//! that start with `:`, and a blank line that ends each message. Only the
//! data is kept; a message's `data` lines are joined with a line break.

/// The most a message may hold, with the line being read: a longer one ends
/// the stream (the module connects again).
pub const MAX_MESSAGE: usize = 256 * 1024;

#[derive(Debug, Default)]
pub struct Reader {
    line: Vec<u8>,
    data: Vec<u8>,
}

impl Reader {
    /// Reads `chunk` and adds each finished message's data to `out`.
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<Vec<u8>>) -> Result<(), String> {
        for &b in chunk {
            if b != b'\n' {
                self.line.push(b);
                if self.line.len() + self.data.len() > MAX_MESSAGE {
                    self.line.clear();
                    self.data.clear();
                    return Err(format!("a message longer than {MAX_MESSAGE} bytes"));
                }
                continue;
            }
            if self.line.last() == Some(&b'\r') {
                self.line.pop();
            }
            let line = std::mem::take(&mut self.line);
            if line.is_empty() {
                if !self.data.is_empty() {
                    out.push(std::mem::take(&mut self.data));
                }
                continue;
            }
            let (field, value) = match line.iter().position(|&c| c == b':') {
                Some(0) => continue, // a comment, such as ": hi"
                Some(i) => {
                    let v = &line[i + 1..];
                    (&line[..i], v.strip_prefix(b" ").unwrap_or(v))
                }
                None => (&line[..], &[][..]),
            };
            if field == b"data" {
                if !self.data.is_empty() {
                    self.data.push(b'\n');
                }
                self.data.extend_from_slice(value);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn messages_are_read_across_chunks() {
        let mut r = Reader::default();
        let mut out = Vec::new();
        r.push(b": hi\n\nid: 1700000000:0\nda", &mut out).unwrap();
        assert!(out.is_empty());
        r.push(
            b"ta: [{\"a\":1}]\r\n\r\nid: 1700000000:1\ndata: [1,\ndata: 2]\n\n",
            &mut out,
        )
        .unwrap();
        assert_eq!(out, vec![b"[{\"a\":1}]".to_vec(), b"[1,\n2]".to_vec()]);
    }

    #[test]
    fn a_message_too_long_is_refused() {
        let mut r = Reader::default();
        let mut out = Vec::new();
        let big = vec![b'x'; MAX_MESSAGE + 1];
        assert!(r.push(b"data: ", &mut out).is_ok());
        assert!(r.push(&big, &mut out).is_err());
        // After the refusal the reader starts afresh.
        r.push(b"\ndata: 1\n\n", &mut out).unwrap();
        assert_eq!(out, vec![b"1".to_vec()]);
    }
}
