//! A `multipart/form-data` body read as it arrives (RFC 7578), for a
//! picture's upload (`POST /chat/pictures`, chat/pictures.rs): its parts by
//! their names and each part's bytes passed on as they come, so that the
//! body is never whole in memory. What the reader holds is bounded: a part's
//! headers at most [`MAX_HEAD`] bytes, and of its data only what could be
//! the start of the next boundary. A part's own `Content-Type` and file
//! name are not read: what a picture is, is read from its bytes.

/// A part's headers, and what comes before the first boundary, in bytes.
pub const MAX_HEAD: usize = 1024;
/// A boundary's characters (RFC 2046).
pub const MAX_BOUNDARY: usize = 70;

/// The boundary of a `multipart/form-data` body, from its `Content-Type`.
pub fn boundary(content_type: &str) -> Option<String> {
    let mut it = content_type.split(';');
    let mime = it.next()?.trim();
    if !mime.eq_ignore_ascii_case("multipart/form-data") {
        return None;
    }
    let b = it.find_map(|p| {
        let (k, v) = p.trim().split_once('=')?;
        k.trim().eq_ignore_ascii_case("boundary").then(|| v.trim())
    })?;
    let b = b.strip_prefix('"').and_then(|x| x.strip_suffix('"')).unwrap_or(b);
    let ok = (1..=MAX_BOUNDARY).contains(&b.len())
        && !b.ends_with(' ')
        && b.bytes().all(|c| (0x20..0x7F).contains(&c) && c != b'"');
    ok.then(|| b.to_owned())
}

/// What the body holds, in its order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ev {
    /// A part begins, with its name.
    Part(String),
    /// The next bytes of the part.
    Data(Vec<u8>),
    /// The part ended.
    PartEnd,
    /// The last boundary: the form is whole.
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum St {
    /// Before the first boundary.
    First,
    /// After a boundary: another part, or the end.
    After,
    /// A part's headers.
    Head,
    /// A part's data.
    Data,
    /// After the last boundary: the rest is not read.
    Done,
}

/// The reader of one body.
#[derive(Debug)]
pub struct Form {
    /// `CRLF--boundary`: what ends a part's data.
    delim: Vec<u8>,
    buf: Vec<u8>,
    st: St,
}

/// Where `needle` first stands in `hay`.
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    let first = *needle.first()?;
    let mut from = 0;
    while let Some(i) = hay[from..].iter().position(|&b| b == first) {
        let at = from + i;
        if hay.len() - at < needle.len() {
            return None;
        }
        if &hay[at..at + needle.len()] == needle {
            return Some(at);
        }
        from = at + 1;
    }
    None
}

/// A part's name, from its headers: `Content-Disposition: form-data;
/// name="…"`.
fn name_of(head: &[u8]) -> Result<String, &'static str> {
    let text = std::str::from_utf8(head).map_err(|_| "a part's headers are not text")?;
    for line in text.split("\r\n") {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        if !k.trim().eq_ignore_ascii_case("content-disposition") {
            continue;
        }
        let mut it = v.split(';');
        if !it
            .next()
            .is_some_and(|d| d.trim().eq_ignore_ascii_case("form-data"))
        {
            return Err("a part that is no form field");
        }
        for p in it {
            let Some((k, v)) = p.trim().split_once('=') else {
                continue;
            };
            if k.trim().eq_ignore_ascii_case("name") {
                let v = v.trim();
                let v = v.strip_prefix('"').and_then(|x| x.split('"').next()).unwrap_or(v);
                return Ok(v.to_owned());
            }
        }
    }
    Err("a part without a name")
}

impl Form {
    pub fn new(boundary: &str) -> Form {
        let mut delim = b"\r\n--".to_vec();
        delim.extend_from_slice(boundary.as_bytes());
        // The body begins with its first boundary: read as if a line break
        // came before it, so that every boundary is the same delimiter.
        Form {
            delim,
            buf: b"\r\n".to_vec(),
            st: St::First,
        }
    }

    /// Whether the last boundary was read.
    pub fn done(&self) -> bool {
        self.st == St::Done
    }

    /// The bytes held now, for the tests of its bound.
    pub fn held(&self) -> usize {
        self.buf.len()
    }

    /// The next bytes of the body: what they complete.
    pub fn feed(&mut self, chunk: &[u8]) -> Result<Vec<Ev>, &'static str> {
        let mut out = Vec::new();
        if self.st == St::Done {
            return Ok(out);
        }
        self.buf.extend_from_slice(chunk);
        loop {
            match self.st {
                St::First => match find(&self.buf, &self.delim) {
                    Some(i) => {
                        self.buf.drain(..i + self.delim.len());
                        self.st = St::After;
                    }
                    None if self.buf.len() > MAX_HEAD + self.delim.len() => {
                        return Err("no boundary where the form begins");
                    }
                    None => break,
                },
                St::After => {
                    if self.buf.len() < 2 {
                        break;
                    }
                    if self.buf.starts_with(b"--") {
                        self.buf.clear();
                        self.st = St::Done;
                        out.push(Ev::End);
                        break;
                    }
                    if !self.buf.starts_with(b"\r\n") {
                        return Err("a boundary followed by something else");
                    }
                    self.buf.drain(..2);
                    self.st = St::Head;
                }
                St::Head => {
                    if self.buf.starts_with(b"\r\n") {
                        return Err("a part without a name");
                    }
                    match find(&self.buf, b"\r\n\r\n") {
                        Some(i) if i <= MAX_HEAD => {
                            let name = name_of(&self.buf[..i])?;
                            self.buf.drain(..i + 4);
                            out.push(Ev::Part(name));
                            self.st = St::Data;
                        }
                        Some(_) => return Err("a part's headers are too long"),
                        None if self.buf.len() > MAX_HEAD + 4 => {
                            return Err("a part's headers are too long");
                        }
                        None => break,
                    }
                }
                St::Data => match find(&self.buf, &self.delim) {
                    Some(i) => {
                        if i > 0 {
                            out.push(Ev::Data(self.buf[..i].to_vec()));
                        }
                        out.push(Ev::PartEnd);
                        self.buf.drain(..i + self.delim.len());
                        self.st = St::After;
                    }
                    None => {
                        // What could be the start of a boundary stays.
                        let keep = self.delim.len() - 1;
                        if self.buf.len() > keep {
                            let n = self.buf.len() - keep;
                            out.push(Ev::Data(self.buf[..n].to_vec()));
                            self.buf.drain(..n);
                        }
                        break;
                    }
                },
                St::Done => break,
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A body of `parts` (name, bytes) as a browser sends it, with its
    /// boundary.
    pub(crate) fn body(parts: &[(&str, &[u8])]) -> (String, Vec<u8>) {
        let b = "----homesmFormBoundary7MA4YWxkTrZu0gW".to_owned();
        let mut out = Vec::new();
        for (name, data) in parts {
            out.extend_from_slice(format!("--{b}\r\n").as_bytes());
            out.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"blob\"\r\n").as_bytes(),
            );
            out.extend_from_slice(b"Content-Type: image/gif\r\n\r\n");
            out.extend_from_slice(data);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(format!("--{b}--\r\n").as_bytes());
        (b, out)
    }

    /// The parts read from `bytes` fed `by` at a time.
    fn read(boundary: &str, bytes: &[u8], by: usize) -> Result<Vec<(String, Vec<u8>)>, &'static str> {
        let mut f = Form::new(boundary);
        let mut parts: Vec<(String, Vec<u8>)> = Vec::new();
        let mut ended = false;
        for c in bytes.chunks(by.max(1)) {
            for e in f.feed(c)? {
                match e {
                    Ev::Part(n) => parts.push((n, Vec::new())),
                    Ev::Data(d) => parts.last_mut().unwrap().1.extend_from_slice(&d),
                    Ev::PartEnd => {}
                    Ev::End => ended = true,
                }
            }
            assert!(f.held() <= MAX_HEAD + 4 + f.delim.len() + by, "{}", f.held());
        }
        if !ended {
            return Err("the form ends early");
        }
        Ok(parts)
    }

    #[test]
    fn the_parts_by_their_names_in_any_pieces() {
        // Data that holds what looks like the start of a boundary.
        let tricky = b"ab\r\n--\r\n----homesmForm\r\n-x\xFF\x00";
        let (b, bytes) = body(&[("picture", tricky), ("small", b"")]);
        for by in [1, 2, 5, 17, 64, 4096] {
            let parts = read(&b, &bytes, by).unwrap();
            assert_eq!(
                parts,
                vec![
                    ("picture".to_owned(), tricky.to_vec()),
                    ("small".to_owned(), Vec::new())
                ],
                "fed {by} at a time"
            );
        }
        assert_eq!(
            boundary("multipart/form-data; boundary=\"a b\""),
            Some("a b".into())
        );
        assert_eq!(
            boundary("Multipart/Form-Data;charset=utf-8; BOUNDARY=xyz"),
            Some("xyz".into())
        );
        assert_eq!(boundary("application/json"), None);
        assert_eq!(boundary("multipart/form-data"), None);
        assert_eq!(
            boundary(&format!("multipart/form-data; boundary={}", "x".repeat(71))),
            None
        );
    }

    #[test]
    fn a_form_that_does_not_hold_is_refused_within_its_bounds() {
        let (b, bytes) = body(&[("picture", b"x")]);
        // Cut before its last boundary.
        assert_eq!(
            read(&b, &bytes[..bytes.len() - 10], 7),
            Err("the form ends early")
        );
        // No boundary where it begins, and headers without end.
        assert_eq!(
            read(&b, &vec![b'a'; 4096], 64),
            Err("no boundary where the form begins")
        );
        let mut long = format!("--{b}\r\n").into_bytes();
        long.extend_from_slice(&vec![b'h'; 2 * MAX_HEAD]);
        assert_eq!(read(&b, &long, 100), Err("a part's headers are too long"));
        // A part with no name, and one that is no form field.
        let nameless = format!("--{b}\r\nContent-Type: image/png\r\n\r\nx\r\n--{b}--\r\n");
        assert_eq!(read(&b, nameless.as_bytes(), 9), Err("a part without a name"));
        let attachment =
            format!("--{b}\r\nContent-Disposition: attachment; name=\"picture\"\r\n\r\nx\r\n--{b}--");
        assert_eq!(
            read(&b, attachment.as_bytes(), 9),
            Err("a part that is no form field")
        );
        // What follows the last boundary is not read.
        let mut more = bytes.clone();
        more.extend_from_slice(b"anything at all");
        assert!(read(&b, &more, 3).is_ok());
    }
}
