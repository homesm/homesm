//! What a picture is, read from its own bytes as they arrive
//! (docs/contracts/api.md, "Chat kept in HomeSM", "Pictures"): JPEG, PNG or
//! WebP by its first bytes, never by a name or a stated type; its size in
//! pixels; and the data that must not be in it, refused where it is found:
//! JPEG's APP1 blocks of Exif and XMP, PNG's `eXIf`, `tEXt`, `iTXt` and
//! `zTXt` chunks, WebP's `EXIF` and `XMP ` chunks.
//!
//! The scan walks the file's own structure (a JPEG's markers and segments,
//! the entropy-coded data between them only for the next marker; PNG's and
//! WebP's chunks) and decodes nothing. It holds at most [`HELD`] bytes
//! whatever the file's size, so that an upload and a camera's still are read
//! as a stream, never whole in memory. A file whose walk does not reach its
//! end (a structure that does not hold, bytes after its end, a file that
//! stops early) is no picture.
//!
//! A person's upload is refused when it carries such data (the page makes
//! every photo anew). A camera's still is copied without it ([`Copying`]):
//! the same walk finds each such block whole, and the copy
//! leaves it out and changes no other byte of the picture; a WebP's size in
//! its RIFF header and its canvas's flags for EXIF and XMP are set to what
//! is left.

/// The most the scan holds at once: a segment's or chunk's first bytes.
pub const HELD: usize = 40;
/// How far back a block found begins, at most: a JPEG's APP1 is known once
/// its marker, length and first [`APP1_LOOK`] bytes are read. A [`Copying`]
/// holds this many bytes back until it is known.
const BACK: usize = 4 + APP1_LOOK;
const _: () = assert!(BACK <= HELD);
/// Bytes a copy writes over itself once it is whole: at this place in the
/// copy, these bytes.
pub type Patch = (u64, Vec<u8>);
/// Blocks of location or device data a copy leaves out of one picture: a
/// camera's Exif and a few XMP blocks (XMP's extension splits a large one);
/// a picture with more is not kept.
pub const MAX_CUTS: usize = 64;
/// The first bytes that tell the kind: a WebP's `RIFF....WEBP`.
const FIRST: usize = 12;

const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
/// The beginnings of a JPEG's APP1 blocks that carry Exif or XMP (Adobe's
/// namespace covers XMP and its extension blocks).
const EXIF: &[u8] = b"Exif\0";
const XMP: &[u8] = b"http://ns.adobe.com/";
/// The APP1 bytes looked at: XMP's extension namespace whole.
const APP1_LOOK: usize = 35;

/// A picture's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Jpeg,
    Png,
    Webp,
}

impl Kind {
    /// As the chat file keeps it (`picture.type`).
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Jpeg => "jpeg",
            Kind::Png => "png",
            Kind::Webp => "webp",
        }
    }
    /// Read back from [`Kind::as_str`].
    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "jpeg" => Some(Kind::Jpeg),
            "png" => Some(Kind::Png),
            "webp" => Some(Kind::Webp),
            _ => None,
        }
    }
    /// Its fixed content type.
    pub fn mime(self) -> &'static str {
        match self {
            Kind::Jpeg => "image/jpeg",
            Kind::Png => "image/png",
            Kind::Webp => "image/webp",
        }
    }
}

/// A picture as its walk found it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    pub kind: Kind,
    pub width: u32,
    pub height: u32,
}

impl Found {
    /// Its longer side.
    pub fn side(&self) -> u32 {
        self.width.max(self.height)
    }
}

/// Why bytes are no picture that chat keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Not JPEG, PNG or WebP by its first bytes.
    Type,
    /// It carries location or device data: which block.
    Metadata(&'static str),
    /// Its structure does not hold: where.
    Broken(&'static str),
}

impl Refused {
    /// In words, for an error's message.
    pub fn why(self) -> String {
        match self {
            Refused::Type => "not a JPEG, PNG or WebP picture by its first bytes".to_owned(),
            Refused::Metadata(what) => {
                format!("it still carries location or device data ({what}): make the picture anew")
            }
            Refused::Broken(what) => format!("not a whole picture: {what}"),
        }
    }
}

/// The scan of one file, fed as its bytes arrive.
#[derive(Debug, Default)]
pub struct Scan {
    first: Vec<u8>,
    walk: Option<Walk>,
    /// Bytes fed so far.
    at: u64,
    cuts: Cuts,
}

/// The blocks of location or device data the walk found: refused, or, for
/// a copy that leaves them out, where each lies in the file (from, to).
#[derive(Debug, Default)]
struct Cuts {
    leave_out: bool,
    list: Vec<(u64, u64)>,
    /// Their bytes together.
    removed: u64,
    /// A WebP's `EXIF`, `XMP ` chunks among them.
    exif: bool,
    xmp: bool,
}

impl Cuts {
    /// A block of `len` bytes from `from`: refused, or left out of a copy.
    fn found(&mut self, what: &'static str, from: u64, len: u64) -> Result<(), Refused> {
        if !self.leave_out {
            return Err(Refused::Metadata(what));
        }
        if self.list.len() >= MAX_CUTS {
            return Err(Refused::Metadata("more blocks of it than a picture holds"));
        }
        self.list.push((from, from + len));
        self.removed += len;
        Ok(())
    }

    /// Where a byte of the file is in the copy: before it, the blocks left
    /// out; none for a byte inside one.
    fn in_copy(&self, at: u64) -> Option<u64> {
        let mut gone = 0;
        for (a, b) in &self.list {
            if at >= *b {
                gone += b - a;
            } else if at >= *a {
                return None;
            }
        }
        Some(at - gone)
    }
}

#[derive(Debug)]
enum Walk {
    Jpeg(Jpeg),
    Png(Png),
    Webp(Webp),
}

impl Scan {
    /// A scan that refuses a file with location or device data.
    pub fn new() -> Scan {
        Scan::default()
    }

    /// A scan for a copy that leaves such data out ([`Copying`]).
    fn leaving_out() -> Scan {
        Scan {
            cuts: Cuts {
                leave_out: true,
                ..Cuts::default()
            },
            ..Scan::default()
        }
    }

    /// The next bytes of the file.
    pub fn feed(&mut self, mut data: &[u8]) -> Result<(), Refused> {
        let at = self.at;
        self.at += data.len() as u64;
        if self.walk.is_none() {
            let k = (FIRST - self.first.len()).min(data.len());
            self.first.extend_from_slice(&data[..k]);
            data = &data[k..];
            if self.first.len() < FIRST {
                return Ok(());
            }
            let mut w = Walk::of(&self.first).ok_or(Refused::Type)?;
            let first = std::mem::take(&mut self.first);
            w.feed(&first, 0, &mut self.cuts)?;
            self.walk = Some(w);
            return match &mut self.walk {
                Some(w) => w.feed(data, FIRST as u64, &mut self.cuts),
                None => Ok(()),
            };
        }
        match &mut self.walk {
            Some(w) => w.feed(data, at, &mut self.cuts),
            None => Ok(()),
        }
    }

    /// What a copy that left blocks out changes in what is left, at its
    /// place in the copy: a WebP's RIFF size, and its canvas's flags for
    /// EXIF and XMP.
    fn patches(&self) -> Vec<Patch> {
        match &self.walk {
            Some(Walk::Webp(w)) if !self.cuts.list.is_empty() => w.patches(&self.cuts),
            _ => Vec::new(),
        }
    }

    /// The file ended: what it is.
    pub fn finish(self) -> Result<Found, Refused> {
        match self.walk {
            Some(w) => w.finish(),
            // Shorter than any picture's first bytes.
            None if Walk::of_start(&self.first) => Err(Refused::Broken("it ends early")),
            None => Err(Refused::Type),
        }
    }
}

/// A copy of a picture as its bytes arrive, without its location or device
/// data (a camera's still): each block the walk finds is left
/// out whole, no other byte of the picture changed. It holds at most
/// [`BACK`] bytes back, beside the piece being fed, until it knows whether
/// they begin such a block.
#[derive(Debug)]
pub struct Copying {
    scan: Scan,
    /// Bytes fed and not yet given, from the file's place `from`.
    held: Vec<u8>,
    from: u64,
    /// The next block to leave out, of the scan's.
    next: usize,
}

impl Default for Copying {
    fn default() -> Self {
        Copying {
            scan: Scan::leaving_out(),
            held: Vec::new(),
            from: 0,
            next: 0,
        }
    }
}

impl Copying {
    pub fn new() -> Copying {
        Copying::default()
    }

    /// The next bytes of the file: what of them the copy takes, and of those
    /// held before, is put in `out`.
    pub fn feed(&mut self, data: &[u8], out: &mut Vec<u8>) -> Result<(), Refused> {
        self.scan.feed(data)?;
        self.held.extend_from_slice(data);
        let known = self.scan.at.saturating_sub(BACK as u64);
        self.give(known, out);
        Ok(())
    }

    /// Gives what is held up to the file's place `upto`, without the blocks
    /// left out.
    fn give(&mut self, upto: u64, out: &mut Vec<u8>) {
        let mut at = self.from;
        while at < upto {
            let (a, b) = self
                .scan
                .cuts
                .list
                .get(self.next)
                .copied()
                .unwrap_or((u64::MAX, u64::MAX));
            if b <= at {
                self.next += 1;
            } else if a <= at {
                at = b.min(upto);
            } else {
                let end = a.min(upto);
                out.extend_from_slice(&self.held[(at - self.from) as usize..(end - self.from) as usize]);
                at = end;
            }
        }
        let gone = usize::try_from(upto - self.from)
            .unwrap_or(self.held.len())
            .min(self.held.len());
        self.held.drain(..gone);
        self.from = upto;
    }

    /// The file ended: the rest of the copy into `out`, what it is, and what
    /// is to be written over the copy at its places once it is whole (a
    /// WebP's RIFF size and flags).
    pub fn finish(mut self, out: &mut Vec<u8>) -> Result<(Found, Vec<Patch>), Refused> {
        let at = self.scan.at;
        self.give(at, out);
        let patches = self.scan.patches();
        Ok((self.scan.finish()?, patches))
    }

    /// The bytes left out so far.
    pub fn left_out(&self) -> u64 {
        self.scan.cuts.removed
    }
}

impl Walk {
    fn of(first: &[u8]) -> Option<Walk> {
        if first.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(Walk::Jpeg(Jpeg::default()))
        } else if first.starts_with(&PNG_MAGIC) {
            Some(Walk::Png(Png::default()))
        } else if first.len() >= FIRST && &first[0..4] == b"RIFF" && &first[8..12] == b"WEBP" {
            Some(Walk::Webp(Webp::default()))
        } else {
            None
        }
    }
    /// Whether bytes too few to tell could begin a picture.
    fn of_start(first: &[u8]) -> bool {
        let n = first.len();
        n > 0
            && ([0xFF, 0xD8, 0xFF][..n.min(3)] == first[..n.min(3)]
                || PNG_MAGIC[..n.min(8)] == first[..n.min(8)]
                || b"RIFF"[..n.min(4)] == first[..n.min(4)])
    }
    /// The next bytes, `at` the place of the first in the file.
    fn feed(&mut self, data: &[u8], at: u64, cuts: &mut Cuts) -> Result<(), Refused> {
        match self {
            Walk::Jpeg(j) => j.feed(data, at, cuts),
            Walk::Png(p) => p.feed(data, at, cuts),
            Walk::Webp(w) => w.feed(data, cuts),
        }
    }
    fn finish(self) -> Result<Found, Refused> {
        let (kind, done, size) = match self {
            Walk::Jpeg(j) => (Kind::Jpeg, matches!(j.st, J::End), j.size),
            Walk::Png(p) => (Kind::Png, matches!(p.st, P::End), p.size),
            Walk::Webp(w) => (Kind::Webp, matches!(w.st, W::End), w.size),
        };
        if !done {
            return Err(Refused::Broken("it ends early"));
        }
        match size {
            Some((width, height)) if width > 0 && height > 0 => Ok(Found { kind, width, height }),
            _ => Err(Refused::Broken("no size in pixels")),
        }
    }
}

/// Takes up to `want` bytes of `data` into `buf`; whether it holds them all.
fn take(buf: &mut Vec<u8>, want: usize, data: &mut &[u8]) -> bool {
    let k = want.saturating_sub(buf.len()).min(data.len());
    buf.extend_from_slice(&data[..k]);
    *data = &data[k..];
    buf.len() >= want
}

/// Passes over up to `left` bytes of `data`; whether none are left.
fn skip(left: &mut u64, data: &mut &[u8]) -> bool {
    let k = usize::try_from(*left).unwrap_or(usize::MAX).min(data.len());
    *data = &data[k..];
    *left -= k as u64;
    *left == 0
}

fn be16(b: &[u8]) -> u32 {
    u32::from(b[0]) << 8 | u32::from(b[1])
}
fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}
fn le16(b: &[u8]) -> u32 {
    u32::from(b[0]) | u32::from(b[1]) << 8
}
fn le24(b: &[u8]) -> u32 {
    u32::from(b[0]) | u32::from(b[1]) << 8 | u32::from(b[2]) << 16
}
fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

// ------------------------------------------------------------------ JPEG

#[derive(Debug, Default)]
enum J {
    /// FF D8.
    #[default]
    Soi,
    /// A marker: its FF, fill bytes, then its code.
    Marker { ff: bool },
    /// A segment's length, after its code.
    Length(u8),
    /// The first bytes of a segment the walk reads; the rest is passed over.
    Head { code: u8, want: usize, rest: u64 },
    /// Passed over; then entropy-coded data when it was a scan's header.
    Skip { left: u64, scan: bool },
    /// Entropy-coded data, up to the next marker.
    Entropy,
    /// An FF in entropy-coded data.
    EntropyFf,
    /// After EOI: nothing may follow.
    End,
}

#[derive(Debug, Default)]
struct Jpeg {
    st: J,
    buf: Vec<u8>,
    size: Option<(u32, u32)>,
}

/// The codes of a frame's header (SOF0 to SOF15, without DHT, JPG and DAC).
fn is_sof(code: u8) -> bool {
    matches!(code, 0xC0..=0xCF) && !matches!(code, 0xC4 | 0xC8 | 0xCC)
}

impl Jpeg {
    fn feed(&mut self, mut d: &[u8], at: u64, cuts: &mut Cuts) -> Result<(), Refused> {
        let len0 = d.len();
        while let Some(&b) = d.first() {
            match self.st {
                J::Soi => {
                    if take(&mut self.buf, 2, &mut d) {
                        if self.buf[..] != [0xFF, 0xD8] {
                            return Err(Refused::Type);
                        }
                        self.buf.clear();
                        self.st = J::Marker { ff: false };
                    }
                }
                J::Marker { ff } => {
                    d = &d[1..];
                    match (ff, b) {
                        (false, 0xFF) => self.st = J::Marker { ff: true },
                        (false, _) => return Err(Refused::Broken("a JPEG marker was expected")),
                        // Fill bytes before a marker's code.
                        (true, 0xFF) => {}
                        (true, code) => self.marker(code)?,
                    }
                }
                J::Length(code) => {
                    if take(&mut self.buf, 2, &mut d) {
                        let len = be16(&self.buf);
                        self.buf.clear();
                        if len < 2 {
                            return Err(Refused::Broken("a JPEG segment's length"));
                        }
                        let rest = u64::from(len - 2);
                        self.st = if code == 0xE1 {
                            J::Head {
                                code,
                                want: usize::try_from(rest).unwrap_or(APP1_LOOK).min(APP1_LOOK),
                                rest,
                            }
                        } else if is_sof(code) {
                            if rest < 5 {
                                return Err(Refused::Broken("a JPEG frame's header"));
                            }
                            J::Head { code, want: 5, rest }
                        } else {
                            J::Skip {
                                left: rest,
                                scan: code == 0xDA,
                            }
                        };
                        self.settle();
                    }
                }
                J::Head { code, want, rest } => {
                    if take(&mut self.buf, want, &mut d) {
                        // The segment from its marker's FF: the FF, its
                        // code, its length, the bytes read.
                        let read = at + (len0 - d.len()) as u64;
                        let from = read - want as u64 - 4;
                        self.head(code, from, 4 + rest, cuts)?;
                        self.buf.clear();
                        self.st = J::Skip {
                            left: rest - want as u64,
                            scan: false,
                        };
                        self.settle();
                    }
                }
                J::Skip { ref mut left, scan } => {
                    if skip(left, &mut d) {
                        self.st = if scan { J::Entropy } else { J::Marker { ff: false } };
                    }
                }
                J::Entropy => match d.iter().position(|&x| x == 0xFF) {
                    Some(i) => {
                        d = &d[i + 1..];
                        self.st = J::EntropyFf;
                    }
                    None => d = &[],
                },
                J::EntropyFf => {
                    d = &d[1..];
                    match b {
                        // A stuffed FF, or a restart marker: still the scan.
                        0x00 | 0xD0..=0xD7 => self.st = J::Entropy,
                        0xFF => {}
                        code => self.marker(code)?,
                    }
                }
                J::End => return Err(Refused::Broken("bytes after the picture's end")),
            }
        }
        Ok(())
    }

    /// A state that needs no bytes moves on at once.
    fn settle(&mut self) {
        if let J::Head { want: 0, rest, .. } = self.st {
            self.st = J::Skip {
                left: rest,
                scan: false,
            };
        }
        if let J::Skip { left: 0, scan } = self.st {
            self.st = if scan { J::Entropy } else { J::Marker { ff: false } };
        }
    }

    fn marker(&mut self, code: u8) -> Result<(), Refused> {
        self.st = match code {
            0xD8 => return Err(Refused::Broken("a second start of a JPEG")),
            0xD9 => J::End,
            // Markers that stand alone.
            0x01 | 0xD0..=0xD7 => J::Marker { ff: false },
            code => J::Length(code),
        };
        self.buf.clear();
        Ok(())
    }

    /// A segment's first bytes were read: the segment is `len` bytes from
    /// `from`.
    fn head(&mut self, code: u8, from: u64, len: u64, cuts: &mut Cuts) -> Result<(), Refused> {
        if code == 0xE1 {
            if self.buf.starts_with(EXIF) {
                return cuts.found("an Exif block", from, len);
            }
            if self.buf.starts_with(XMP) {
                return cuts.found("an XMP block", from, len);
            }
        } else if is_sof(code) && self.size.is_none() {
            self.size = Some((be16(&self.buf[3..5]), be16(&self.buf[1..3])));
        }
        Ok(())
    }
}

// ------------------------------------------------------------------ PNG

#[derive(Debug, Default)]
enum P {
    /// The 8 bytes of the signature.
    #[default]
    Sig,
    /// A chunk's length and type.
    Head,
    /// IHDR's width and height, then the rest of it.
    Ihdr { rest: u64 },
    /// A chunk's data and CRC, passed over.
    Skip { left: u64 },
    /// After IEND: nothing may follow.
    End,
}

#[derive(Debug, Default)]
struct Png {
    st: P,
    buf: Vec<u8>,
    size: Option<(u32, u32)>,
    /// IEND was read: its CRC is the last that is passed over.
    last: bool,
}

/// PNG's chunks that carry location or device data.
const PNG_META: [(&[u8; 4], &str); 4] = [
    (b"eXIf", "an eXIf chunk"),
    (b"tEXt", "a tEXt chunk"),
    (b"iTXt", "an iTXt chunk"),
    (b"zTXt", "a zTXt chunk"),
];

impl Png {
    fn feed(&mut self, mut d: &[u8], at: u64, cuts: &mut Cuts) -> Result<(), Refused> {
        let len0 = d.len();
        while !d.is_empty() {
            match self.st {
                P::Sig => {
                    if take(&mut self.buf, 8, &mut d) {
                        if self.buf[..] != PNG_MAGIC {
                            return Err(Refused::Type);
                        }
                        self.buf.clear();
                        self.st = P::Head;
                    }
                }
                P::Head => {
                    if take(&mut self.buf, 8, &mut d) {
                        let len = be32(&self.buf[0..4]);
                        let kind = [self.buf[4], self.buf[5], self.buf[6], self.buf[7]];
                        self.buf.clear();
                        if len > 0x7FFF_FFFF {
                            return Err(Refused::Broken("a PNG chunk's length"));
                        }
                        let with_crc = u64::from(len) + 4;
                        if let Some((_, what)) = PNG_META.iter().find(|(k, _)| **k == kind) {
                            if cuts.leave_out && self.size.is_none() {
                                return Err(Refused::Broken("a PNG begins with its IHDR"));
                            }
                            // The chunk whole: its length, type, data and CRC.
                            let from = at + (len0 - d.len()) as u64 - 8;
                            cuts.found(what, from, 8 + with_crc)?;
                            self.st = P::Skip { left: with_crc };
                            continue;
                        }
                        match (&kind, self.size) {
                            (b"IHDR", None) if len == 13 => self.st = P::Ihdr { rest: with_crc - 8 },
                            (_, None) => return Err(Refused::Broken("a PNG begins with its IHDR")),
                            (b"IHDR", Some(_)) => return Err(Refused::Broken("a second IHDR")),
                            (b"IEND", Some(_)) => {
                                self.last = true;
                                self.st = P::Skip { left: with_crc };
                            }
                            _ => self.st = P::Skip { left: with_crc },
                        }
                    }
                }
                P::Ihdr { rest } => {
                    if take(&mut self.buf, 8, &mut d) {
                        self.size = Some((be32(&self.buf[0..4]), be32(&self.buf[4..8])));
                        self.buf.clear();
                        self.st = P::Skip { left: rest };
                    }
                }
                P::Skip { ref mut left } => {
                    if skip(left, &mut d) {
                        self.st = if self.last { P::End } else { P::Head };
                    }
                }
                P::End => return Err(Refused::Broken("bytes after the picture's end")),
            }
        }
        Ok(())
    }
}

// ------------------------------------------------------------------ WebP

#[derive(Debug, Default)]
enum W {
    /// `RIFF`, its size, `WEBP`.
    #[default]
    Riff,
    /// A chunk's FourCC and size.
    Head,
    /// The first bytes of an image chunk, for its size in pixels; the rest
    /// of it passed over.
    Dims { four: [u8; 4], want: usize, rest: u64 },
    /// A chunk's data and padding, passed over.
    Skip { left: u64 },
    /// The RIFF's end: nothing may follow.
    End,
}

#[derive(Debug, Default)]
struct Webp {
    st: W,
    buf: Vec<u8>,
    size: Option<(u32, u32)>,
    /// Bytes walked from the file's start, and its end as the RIFF says.
    at: u64,
    end: u64,
    /// The canvas's flags (`VP8X`) and their place in the file.
    flags: Option<(u64, u8)>,
}

/// A WebP canvas's flags for its EXIF and XMP chunks.
const VP8X_EXIF: u8 = 0x08;
const VP8X_XMP: u8 = 0x04;

impl Webp {
    /// After blocks were left out: the RIFF's size, and the canvas's flags
    /// without the chunks that are no longer there.
    fn patches(&self, cuts: &Cuts) -> Vec<Patch> {
        let size = (self.end - 8).saturating_sub(cuts.removed);
        let mut out = vec![(4, u32::try_from(size).unwrap_or(u32::MAX).to_le_bytes().to_vec())];
        if let Some((at, f)) = self.flags {
            let mut g = f;
            if cuts.exif {
                g &= !VP8X_EXIF;
            }
            if cuts.xmp {
                g &= !VP8X_XMP;
            }
            if let Some(to) = cuts.in_copy(at).filter(|_| g != f) {
                out.push((to, vec![g]));
            }
        }
        out
    }

    fn feed(&mut self, mut d: &[u8], cuts: &mut Cuts) -> Result<(), Refused> {
        while !d.is_empty() {
            let before = d.len();
            match self.st {
                W::Riff => {
                    if take(&mut self.buf, 12, &mut d) {
                        if &self.buf[0..4] != b"RIFF" || &self.buf[8..12] != b"WEBP" {
                            return Err(Refused::Type);
                        }
                        self.end = u64::from(le32(&self.buf[4..8])) + 8;
                        self.buf.clear();
                        if self.end < 12 + 8 {
                            return Err(Refused::Broken("a WebP's size"));
                        }
                        self.st = W::Head;
                    }
                }
                W::Head => {
                    if take(&mut self.buf, 8, &mut d) {
                        let four = [self.buf[0], self.buf[1], self.buf[2], self.buf[3]];
                        let len = u64::from(le32(&self.buf[4..8]));
                        self.buf.clear();
                        let padded = len + (len & 1);
                        let at = self.at + (before - d.len()) as u64;
                        if at + padded > self.end {
                            return Err(Refused::Broken("a WebP chunk beyond the file's end"));
                        }
                        let meta = match &four {
                            b"EXIF" => Some("an EXIF chunk"),
                            b"XMP " => Some("an XMP chunk"),
                            _ => None,
                        };
                        if let Some(what) = meta {
                            // The chunk whole: its FourCC, size, data and
                            // padding.
                            cuts.found(what, at - 8, 8 + padded)?;
                            cuts.exif |= &four == b"EXIF";
                            cuts.xmp |= &four == b"XMP ";
                            self.st = W::Skip { left: padded };
                        } else {
                            self.head(four, len, padded)?;
                        }
                    }
                }
                W::Dims { four, want, rest } => {
                    if take(&mut self.buf, want, &mut d) {
                        if &four == b"VP8X" {
                            let at = self.at + (before - d.len()) as u64;
                            self.flags = Some((at - want as u64, self.buf[0]));
                        }
                        self.dims(&four)?;
                        self.buf.clear();
                        self.st = W::Skip { left: rest };
                    }
                }
                W::Skip { ref mut left } => {
                    skip(left, &mut d);
                }
                W::End => return Err(Refused::Broken("bytes after the picture's end")),
            }
            self.at += (before - d.len()) as u64;
            if let W::Skip { left: 0 } = self.st {
                self.st = if self.at >= self.end { W::End } else { W::Head };
            }
        }
        Ok(())
    }

    /// A chunk that is no such data: its first bytes are read when it holds
    /// the image's size, the rest passed over.
    fn head(&mut self, four: [u8; 4], len: u64, padded: u64) -> Result<(), Refused> {
        let want = match &four {
            b"VP8X" | b"VP8 " => 10,
            b"VP8L" => 5,
            _ => 0,
        };
        self.st = if want == 0 {
            W::Skip { left: padded }
        } else if len < want as u64 {
            return Err(Refused::Broken("a WebP image chunk's header"));
        } else {
            W::Dims {
                four,
                want,
                rest: padded - want as u64,
            }
        };
        Ok(())
    }

    fn dims(&mut self, four: &[u8; 4]) -> Result<(), Refused> {
        let b = &self.buf;
        let size = match four {
            // The canvas: it comes first and holds for the whole file.
            b"VP8X" => Some((le24(&b[4..7]) + 1, le24(&b[7..10]) + 1)),
            b"VP8 " => {
                if b[3..6] != [0x9D, 0x01, 0x2A] {
                    return Err(Refused::Broken("a VP8 frame's start"));
                }
                Some((le16(&b[6..8]) & 0x3FFF, le16(&b[8..10]) & 0x3FFF))
            }
            b"VP8L" => {
                if b[0] != 0x2F {
                    return Err(Refused::Broken("a VP8L image's signature"));
                }
                let bits = le32(&b[1..5]);
                Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1))
            }
            _ => None,
        };
        if self.size.is_none() {
            self.size = size;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A JPEG of `w`×`h`, its walk's shape whole: SOI, JFIF, a quantisation
    /// table, the frame's header, a Huffman table, a scan with a stuffed FF
    /// and a restart marker, EOI; `app1` put in after JFIF.
    pub(crate) fn jpeg(w: u16, h: u16, app1: Option<&[u8]>) -> Vec<u8> {
        let mut j = vec![0xFF, 0xD8];
        let seg = |j: &mut Vec<u8>, code: u8, data: &[u8]| {
            j.extend_from_slice(&[0xFF, code]);
            j.extend_from_slice(&u16::try_from(data.len() + 2).unwrap().to_be_bytes());
            j.extend_from_slice(data);
        };
        seg(&mut j, 0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        if let Some(a) = app1 {
            seg(&mut j, 0xE1, a);
        }
        seg(&mut j, 0xDB, &[0; 65]);
        let mut sof = vec![8];
        sof.extend_from_slice(&h.to_be_bytes());
        sof.extend_from_slice(&w.to_be_bytes());
        sof.extend_from_slice(&[1, 1, 0x11, 0]);
        seg(&mut j, 0xC0, &sof);
        seg(&mut j, 0xC4, &[0; 20]);
        seg(&mut j, 0xDA, &[1, 1, 0, 0, 0x3F, 0]);
        j.extend_from_slice(&[0x12, 0xFF, 0x00, 0x34, 0xFF, 0xD0, 0x56]);
        j.extend_from_slice(&[0xFF, 0xD9]);
        j
    }

    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&[0; 4]);
    }

    /// A PNG of `w`×`h`, with `extra` chunks before its data.
    pub(crate) fn png(w: u32, h: u32, extra: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut p = PNG_MAGIC.to_vec();
        let mut ihdr = w.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        chunk(&mut p, b"IHDR", &ihdr);
        for (k, d) in extra {
            chunk(&mut p, k, d);
        }
        chunk(&mut p, b"IDAT", &[0x78, 0x9C, 1, 2, 3]);
        chunk(&mut p, b"IEND", &[]);
        p
    }

    fn riff(chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let mut body = b"WEBP".to_vec();
        for (k, d) in chunks {
            body.extend_from_slice(*k);
            body.extend_from_slice(&u32::try_from(d.len()).unwrap().to_le_bytes());
            body.extend_from_slice(d);
            if d.len() % 2 == 1 {
                body.push(0);
            }
        }
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&u32::try_from(body.len()).unwrap().to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// A lossy WebP of `w`×`h`.
    pub(crate) fn webp(w: u16, h: u16) -> Vec<u8> {
        let mut vp8 = vec![0x10, 0x02, 0x00, 0x9D, 0x01, 0x2A];
        vp8.extend_from_slice(&w.to_le_bytes());
        vp8.extend_from_slice(&h.to_le_bytes());
        vp8.extend_from_slice(&[7, 7, 7]);
        riff(&[(b"VP8 ", vp8)])
    }

    /// An extended WebP of `w`×`h` with `extra` chunks after its image.
    pub(crate) fn webp_x(w: u32, h: u32, extra: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let mut x = vec![0, 0, 0, 0];
        x.extend_from_slice(&(w - 1).to_le_bytes()[..3]);
        x.extend_from_slice(&(h - 1).to_le_bytes()[..3]);
        let bits: u32 = (w - 1) | (h - 1) << 14;
        let mut l = vec![0x2F];
        l.extend_from_slice(&bits.to_le_bytes());
        l.push(0);
        let mut all = vec![(b"VP8X", x), (b"VP8L", l)];
        all.extend(extra.iter().map(|(k, d)| (*k, d.clone())));
        riff(&all)
    }

    /// The scan of `bytes`, fed `by` bytes at a time.
    pub(crate) fn scan(bytes: &[u8], by: usize) -> Result<Found, Refused> {
        let mut s = Scan::new();
        for c in bytes.chunks(by.max(1)) {
            s.feed(c)?;
        }
        s.finish()
    }

    fn every_way(bytes: &[u8]) -> Result<Found, Refused> {
        let whole = scan(bytes, bytes.len());
        for by in [1, 2, 3, 7, 13, 64] {
            assert_eq!(scan(bytes, by), whole, "fed {by} at a time");
        }
        whole
    }

    #[test]
    fn the_three_kinds_by_their_first_bytes_with_their_size_fed_in_any_pieces() {
        assert_eq!(
            every_way(&jpeg(1600, 1200, None)),
            Ok(Found {
                kind: Kind::Jpeg,
                width: 1600,
                height: 1200
            })
        );
        assert_eq!(
            every_way(&png(320, 240, &[(b"pHYs", &[0u8; 9][..])])),
            Ok(Found {
                kind: Kind::Png,
                width: 320,
                height: 240
            })
        );
        assert_eq!(
            every_way(&webp(800, 601)),
            Ok(Found {
                kind: Kind::Webp,
                width: 800,
                height: 601
            })
        );
        assert_eq!(
            every_way(&webp_x(1000, 750, &[(b"ICCP", vec![1, 2, 3])])),
            Ok(Found {
                kind: Kind::Webp,
                width: 1000,
                height: 750
            })
        );
        // An APP1 that is neither Exif nor XMP is no such data.
        assert!(every_way(&jpeg(10, 10, Some(b"something else"))).is_ok());
    }

    #[test]
    fn location_and_device_data_are_refused_in_each_format() {
        let exif = b"Exif\0\0MM\0*\0\0\0\x08";
        assert_eq!(
            every_way(&jpeg(10, 10, Some(exif))),
            Err(Refused::Metadata("an Exif block"))
        );
        let xmp = b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta/>";
        assert_eq!(
            every_way(&jpeg(10, 10, Some(xmp))),
            Err(Refused::Metadata("an XMP block"))
        );
        let ext = b"http://ns.adobe.com/xmp/extension/\0ABCDEF";
        assert_eq!(
            every_way(&jpeg(10, 10, Some(ext))),
            Err(Refused::Metadata("an XMP block"))
        );
        // An APP1 too short to tell is no such data.
        assert!(every_way(&jpeg(10, 10, Some(b"Ex"))).is_ok());
        for (k, what) in PNG_META {
            assert_eq!(
                every_way(&png(10, 10, &[(k, &b"GPS\0north"[..])])),
                Err(Refused::Metadata(what)),
                "{what}"
            );
        }
        assert_eq!(
            every_way(&webp_x(10, 10, &[(b"EXIF", b"MM\0*".to_vec())])),
            Err(Refused::Metadata("an EXIF chunk"))
        );
        assert_eq!(
            every_way(&webp_x(10, 10, &[(b"XMP ", b"<x:xmpmeta/>".to_vec())])),
            Err(Refused::Metadata("an XMP chunk"))
        );
    }

    #[test]
    fn another_type_and_broken_structures_are_no_picture() {
        assert_eq!(every_way(b"GIF89a\x01\0\x01\0\0\0\0;"), Err(Refused::Type));
        assert_eq!(
            every_way(b"<svg xmlns='http://www.w3.org/2000/svg'/>"),
            Err(Refused::Type)
        );
        assert_eq!(every_way(b""), Err(Refused::Type));
        assert_eq!(every_way(&[0xFF, 0xD8]), Err(Refused::Broken("it ends early")));
        // Cut short, or with bytes after the end.
        for good in [jpeg(10, 10, None), png(10, 10, &[]), webp(10, 10)] {
            let cut = &good[..good.len() - 3];
            assert!(
                matches!(every_way(cut), Err(Refused::Broken(_))),
                "{:?}",
                scan(cut, 1)
            );
            let mut more = good.clone();
            more.extend_from_slice(b"Exif\0\0 hidden after the end");
            assert_eq!(
                every_way(&more),
                Err(Refused::Broken("bytes after the picture's end"))
            );
        }
        // A PNG that does not begin with its IHDR, and one with no size.
        let mut p = PNG_MAGIC.to_vec();
        chunk(&mut p, b"IDAT", &[1]);
        assert_eq!(every_way(&p), Err(Refused::Broken("a PNG begins with its IHDR")));
        assert_eq!(
            every_way(&jpeg(0, 10, None)),
            Err(Refused::Broken("no size in pixels"))
        );
        // A WebP whose chunk reaches past the RIFF's end.
        let mut w = webp(10, 10);
        w[4] = 10;
        assert!(matches!(every_way(&w), Err(Refused::Broken(_))));
        // A JPEG with garbage where a marker belongs (after its JFIF).
        let mut j = jpeg(10, 10, None);
        j.insert(20, 0x00);
        assert_eq!(every_way(&j), Err(Refused::Broken("a JPEG marker was expected")));
    }

    #[test]
    fn the_scan_holds_a_few_bytes_whatever_the_file() {
        // A segment of 60 KiB and a chunk of 1 MiB pass through without
        // being held.
        let big = vec![b'a'; 60 * 1024];
        let j = jpeg(10, 10, Some(&big));
        let mut s = Scan::new();
        for c in j.chunks(4096) {
            s.feed(c).unwrap();
            if let Some(Walk::Jpeg(x)) = &s.walk {
                assert!(x.buf.len() <= HELD);
            }
        }
        assert!(s.finish().is_ok());
        let data = vec![0u8; 1024 * 1024];
        let p = png(10, 10, &[(b"IDAT", data.as_slice())]);
        let mut s = Scan::new();
        for c in p.chunks(4096) {
            s.feed(c).unwrap();
            if let Some(Walk::Png(x)) = &s.walk {
                assert!(x.buf.len() <= HELD);
            }
        }
        assert!(s.finish().is_ok());
    }

    /// A copy of `bytes` fed `by` at a time, what it writes over itself put
    /// in; it holds at most [`BACK`] bytes between pieces.
    fn copied(bytes: &[u8], by: usize) -> Result<(Vec<u8>, Found), Refused> {
        let mut c = Copying::new();
        let mut out = Vec::new();
        for p in bytes.chunks(by.max(1)) {
            c.feed(p, &mut out)?;
            assert!(c.held.len() <= BACK, "{} held", c.held.len());
        }
        let (found, patches) = c.finish(&mut out)?;
        for (at, b) in patches {
            let at = usize::try_from(at).unwrap();
            out[at..at + b.len()].copy_from_slice(&b);
        }
        Ok((out, found))
    }

    fn copied_every_way(bytes: &[u8]) -> Result<Vec<u8>, Refused> {
        let whole = copied(bytes, bytes.len());
        for by in [1, 2, 3, 7, 13, 64] {
            assert_eq!(copied(bytes, by), whole, "fed {by} at a time");
        }
        whole.map(|(b, _)| b)
    }

    /// A JPEG of 10×10 with these segments after its JFIF, each as
    /// `(code, data)`, and `fill` bytes before the first's marker.
    fn jpeg_with(segments: &[(u8, Vec<u8>)], fill: usize) -> Vec<u8> {
        let j = jpeg(10, 10, None);
        let mut out = j[..20].to_vec();
        for (i, (code, data)) in segments.iter().enumerate() {
            if i == 0 {
                out.extend(std::iter::repeat_n(0xFF, fill));
            }
            out.extend_from_slice(&[0xFF, *code]);
            out.extend_from_slice(&u16::try_from(data.len() + 2).unwrap().to_be_bytes());
            out.extend_from_slice(data);
        }
        out.extend_from_slice(&j[20..]);
        out
    }

    #[test]
    fn a_copy_leaves_out_each_kind_of_location_or_device_data_and_changes_no_other_byte() {
        let exif = b"Exif\0\0MM\0*\0\0\0\x08GPS north 51.51".to_vec();
        let xmp = b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta>Nikon</x:xmpmeta>".to_vec();
        let ext = b"http://ns.adobe.com/xmp/extension/\0ABCDEF0123456789".to_vec();
        let clean = jpeg(10, 10, None);
        // A JPEG's Exif, XMP and XMP's extension, one or several, with a
        // block that is no such data kept; also with fill bytes before.
        for (what, segs) in [
            ("Exif", vec![(0xE1, exif.clone())]),
            ("XMP", vec![(0xE1, xmp.clone())]),
            ("XMP's extension", vec![(0xE1, ext.clone())]),
            (
                "all three",
                vec![(0xE1, exif.clone()), (0xE1, xmp.clone()), (0xE1, ext.clone())],
            ),
        ] {
            assert_eq!(
                copied_every_way(&jpeg_with(&segs, 0)),
                Ok(clean.clone()),
                "{what}"
            );
        }
        let kept = jpeg_with(
            &[
                (0xE1, b"something else".to_vec()),
                (0xE2, b"ICC_PROFILE\0".to_vec()),
            ],
            0,
        );
        assert_eq!(
            copied_every_way(&kept),
            Ok(kept.clone()),
            "no such data: as it is"
        );
        let with_fill = copied_every_way(&jpeg_with(&[(0xE1, exif.clone())], 3)).unwrap();
        assert_eq!(scan(&with_fill, 7), scan(&clean, 7), "fill bytes before it stay");
        // A PNG's eXIf, tEXt, iTXt and zTXt, around a chunk that stays.
        for (k, what) in PNG_META {
            let p = png(10, 10, &[(b"pHYs", &[0u8; 9][..]), (k, &b"GPS\0north"[..])]);
            assert_eq!(
                copied_every_way(&p),
                Ok(png(10, 10, &[(b"pHYs", &[0u8; 9][..])])),
                "{what}"
            );
        }
        // A WebP's EXIF and XMP chunks: its RIFF size and its canvas's
        // flags follow; odd sizes keep their padding.
        let mut w = webp_x(
            10,
            10,
            &[
                (b"EXIF", b"MM\0*\0".to_vec()),
                (b"XMP ", b"<x:xmpmeta/>".to_vec()),
            ],
        );
        w[20] |= VP8X_EXIF | VP8X_XMP;
        assert_eq!(copied_every_way(&w), Ok(webp_x(10, 10, &[])));
        let iccp = webp_x(10, 10, &[(b"ICCP", vec![1, 2, 3]), (b"EXIF", vec![9; 7])]);
        assert_eq!(
            copied_every_way(&iccp),
            Ok(webp_x(10, 10, &[(b"ICCP", vec![1, 2, 3])]))
        );
        // What carries none is copied byte for byte, and its size found.
        for good in [clean.clone(), png(320, 240, &[]), webp(800, 601)] {
            let (b, found) = copied(&good, 5).unwrap();
            assert_eq!(b, good);
            assert_eq!(Ok(found), scan(&good, 5));
        }
        // A broken picture or another type is still refused.
        assert_eq!(
            copied(b"GIF89a\x01\0\x01\0\0\0\0;", 3).map(|x| x.0),
            Err(Refused::Type)
        );
        let cut = jpeg_with(&[(0xE1, exif.clone())], 0);
        assert!(matches!(
            copied(&cut[..cut.len() - 3], 4),
            Err(Refused::Broken(_))
        ));
    }

    #[test]
    fn a_copy_leaves_out_at_most_its_blocks_and_holds_a_few_bytes_whatever_the_file() {
        let exif = b"Exif\0\0MM\0*".to_vec();
        let at_most: Vec<(u8, Vec<u8>)> = (0..MAX_CUTS).map(|_| (0xE1, exif.clone())).collect();
        assert_eq!(copied_every_way(&jpeg_with(&at_most, 0)), Ok(jpeg(10, 10, None)));
        let more: Vec<(u8, Vec<u8>)> = (0..=MAX_CUTS).map(|_| (0xE1, exif.clone())).collect();
        assert!(matches!(
            copied(&jpeg_with(&more, 0), 64),
            Err(Refused::Metadata(_))
        ));
        // An XMP block of 60 KiB is left out without being held.
        let mut big = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
        big.resize(60 * 1024, b'x');
        let (b, _) = copied(&jpeg_with(&[(0xE1, big)], 0), 4096).unwrap();
        assert_eq!(b, jpeg(10, 10, None));
    }
}
