//! A ZIP file written as it streams (PKWARE's APPNOTE, the parts every
//! reader takes): each entry stored as it is (method 0, no compression: no
//! compressor's memory and no processor time on the hub), its name in UTF-8,
//! its CRC-32 and sizes in a data descriptor after its bytes, so nothing is
//! held whole and nothing is read twice; the central directory at the end.
//! No ZIP64: a file holds at most [`MAX_ENTRIES`] entries and [`MAX_BYTES`],
//! far above a home's chat (its cap is 1 GiB).

/// Entries in one file: what its central directory holds in memory until
/// the end, about 100 bytes each.
pub const MAX_ENTRIES: usize = 10_000;
/// A file's bytes, its central directory included: below ZIP64's 4 GiB.
pub const MAX_BYTES: u64 = 0xFFFF_0000;
/// The bytes of an entry's name.
pub const MAX_NAME: usize = 512;
/// What the end of a file takes beyond the central directory's entries.
const END: u64 = 22;
/// What one entry takes beyond its bytes and twice its name: its local
/// header, its data descriptor and its entry in the central directory.
const OVERHEAD: u64 = 30 + 16 + 46;

/// The CRC-32 of ZIP (IEEE 802.3, reflected), a byte at a time from a table.
const TABLE: [u32; 256] = {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};

/// A running CRC-32.
#[derive(Debug, Clone, Copy)]
pub struct Crc(u32);

impl Default for Crc {
    fn default() -> Self {
        Crc(0xFFFF_FFFF)
    }
}

impl Crc {
    pub fn update(&mut self, data: &[u8]) {
        let mut c = self.0;
        for b in data {
            c = TABLE[((c ^ u32::from(*b)) & 0xFF) as usize] ^ (c >> 8);
        }
        self.0 = c;
    }
    pub fn value(self) -> u32 {
        !self.0
    }
}

/// Why an entry cannot be added: the file holds as many as it may.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Full;

/// An entry written, for the central directory.
#[derive(Debug)]
struct Entry {
    name: String,
    crc: u32,
    size: u32,
    offset: u32,
}

/// The entry being written.
#[derive(Debug)]
struct Open {
    name: String,
    crc: Crc,
    size: u64,
    offset: u64,
}

/// A ZIP file being written into a caller's buffer, which sends it on.
#[derive(Debug)]
pub struct Zip {
    /// Bytes written so far.
    offset: u64,
    entries: Vec<Entry>,
    open: Option<Open>,
    /// The time every entry carries, in MS-DOS form (date, time).
    dos: (u16, u16),
    /// The bytes its central directory will take.
    directory: u64,
}

fn u16le(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn u32le(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// General purpose flags: sizes and CRC in a data descriptor (bit 3), the
/// name in UTF-8 (bit 11).
const FLAGS: u16 = 0x0008 | 0x0800;
/// Version 2.0, which a data descriptor needs.
const VERSION: u16 = 20;

impl Zip {
    /// A file whose entries carry a time of day as the home reads it: its
    /// civil `year`, `month`, `day`, `hour`, `minute`, `second`.
    pub fn new(c: &homesm_base::time::Civil) -> Zip {
        let year = u16::try_from((c.year - 1980).clamp(0, 127)).unwrap_or(0);
        let date = (year << 9) | ((c.month as u16 & 0x0F) << 5) | (c.day as u16 & 0x1F);
        let time =
            ((c.hour as u16 & 0x1F) << 11) | ((c.minute as u16 & 0x3F) << 5) | ((c.second as u16 / 2) & 0x1F);
        Zip {
            offset: 0,
            entries: Vec::new(),
            open: None,
            dos: (date, time),
            directory: 0,
        }
    }

    /// Whether an entry of `name` with `bytes` still fits in the file.
    pub fn room(&self, name: &str, bytes: u64) -> bool {
        let open = self.open.as_ref().map_or(0, |o| o.size);
        self.entries.len() + usize::from(self.open.is_some()) < MAX_ENTRIES
            && name.len() <= MAX_NAME
            && self.offset + open + bytes + OVERHEAD + 2 * name.len() as u64 + self.directory + END
                <= MAX_BYTES
    }

    /// Whether `bytes` more fit into the entry being written.
    pub fn fits(&self, bytes: u64) -> bool {
        let open = self
            .open
            .as_ref()
            .map_or(0, |o| o.size + 16 + 46 + o.name.len() as u64);
        self.offset + open + bytes + self.directory + END <= MAX_BYTES
    }

    /// Begins an entry, ending one that is open: its local header goes
    /// into `out`.
    pub fn begin(&mut self, name: &str, out: &mut Vec<u8>) -> Result<(), Full> {
        self.end(out);
        if !self.room(name, 0) {
            return Err(Full);
        }
        let start = out.len();
        u32le(out, 0x0403_4b50);
        u16le(out, VERSION);
        u16le(out, FLAGS);
        u16le(out, 0);
        u16le(out, self.dos.1);
        u16le(out, self.dos.0);
        u32le(out, 0);
        u32le(out, 0);
        u32le(out, 0);
        u16le(out, name.len() as u16);
        u16le(out, 0);
        out.extend_from_slice(name.as_bytes());
        self.open = Some(Open {
            name: name.to_owned(),
            crc: Crc::default(),
            size: 0,
            offset: self.offset,
        });
        self.offset += (out.len() - start) as u64;
        Ok(())
    }

    /// Bytes of the entry being written, into `out`; none without one.
    pub fn write(&mut self, data: &[u8], out: &mut Vec<u8>) {
        if let Some(o) = self.open.as_mut() {
            o.crc.update(data);
            o.size += data.len() as u64;
            out.extend_from_slice(data);
        }
    }

    /// Ends the entry being written: its data descriptor goes into `out`.
    pub fn end(&mut self, out: &mut Vec<u8>) {
        let Some(o) = self.open.take() else { return };
        let (crc, size) = (o.crc.value(), u32::try_from(o.size).unwrap_or(u32::MAX));
        u32le(out, 0x0807_4b50);
        u32le(out, crc);
        u32le(out, size);
        u32le(out, size);
        self.offset += o.size + 16;
        self.directory += 46 + o.name.len() as u64;
        self.entries.push(Entry {
            name: o.name,
            crc,
            size,
            offset: u32::try_from(o.offset).unwrap_or(u32::MAX),
        });
    }

    /// Ends the file: its central directory and its end go into `out`.
    pub fn finish(mut self, out: &mut Vec<u8>) {
        self.end(out);
        let start = self.offset;
        let mut size = 0u64;
        for e in &self.entries {
            let at = out.len();
            u32le(out, 0x0201_4b50);
            u16le(out, VERSION);
            u16le(out, VERSION);
            u16le(out, FLAGS);
            u16le(out, 0);
            u16le(out, self.dos.1);
            u16le(out, self.dos.0);
            u32le(out, e.crc);
            u32le(out, e.size);
            u32le(out, e.size);
            u16le(out, e.name.len() as u16);
            u16le(out, 0);
            u16le(out, 0);
            u16le(out, 0);
            u16le(out, 0);
            u32le(out, 0);
            u32le(out, e.offset);
            out.extend_from_slice(e.name.as_bytes());
            size += (out.len() - at) as u64;
        }
        let n = u16::try_from(self.entries.len()).unwrap_or(u16::MAX);
        u32le(out, 0x0605_4b50);
        u16le(out, 0);
        u16le(out, 0);
        u16le(out, n);
        u16le(out, n);
        u32le(out, u32::try_from(size).unwrap_or(u32::MAX));
        u32le(out, u32::try_from(start).unwrap_or(u32::MAX));
        u16le(out, 0);
    }

    /// Entries written so far, the open one counted.
    pub fn entries(&self) -> usize {
        self.entries.len() + usize::from(self.open.is_some())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// One entry as a reader finds it through the central directory, its
    /// bytes checked against its CRC and its local header.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) struct Read {
        pub(crate) name: String,
        pub(crate) bytes: Vec<u8>,
    }

    fn le16(b: &[u8], at: usize) -> usize {
        usize::from(u16::from_le_bytes([b[at], b[at + 1]]))
    }
    fn le32(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }

    /// Reads a ZIP file as a program that reads its central directory does.
    pub(crate) fn unzip(b: &[u8]) -> Vec<Read> {
        let end = b.len() - 22;
        assert_eq!(le32(b, end), 0x0605_4b50, "the end of the file");
        let n = le16(b, end + 10);
        let mut at = le32(b, end + 16) as usize;
        assert_eq!(le32(b, end + 12) as usize, end - at, "the directory's size");
        let mut out = Vec::new();
        for _ in 0..n {
            assert_eq!(le32(b, at), 0x0201_4b50);
            assert_eq!(le16(b, at + 8) as u16, FLAGS);
            let crc = le32(b, at + 16);
            let size = le32(b, at + 20) as usize;
            assert_eq!(le32(b, at + 24) as usize, size, "stored as it is");
            let name_len = le16(b, at + 28);
            let local = le32(b, at + 42) as usize;
            let name = String::from_utf8(b[at + 46..at + 46 + name_len].to_vec()).unwrap();
            at += 46 + name_len;
            // Its local header names it again, its bytes follow, then the
            // data descriptor with the same CRC and size.
            assert_eq!(le32(b, local), 0x0403_4b50);
            let ln = le16(b, local + 26);
            assert_eq!(&b[local + 30..local + 30 + ln], name.as_bytes());
            let data = local + 30 + ln + le16(b, local + 28);
            let bytes = b[data..data + size].to_vec();
            assert_eq!(le32(b, data + size), 0x0807_4b50);
            assert_eq!(
                (le32(b, data + size + 4), le32(b, data + size + 8) as usize),
                (crc, size)
            );
            let mut c = Crc::default();
            c.update(&bytes);
            assert_eq!(c.value(), crc, "{name}: its CRC");
            out.push(Read { name, bytes });
        }
        out
    }

    fn civil() -> homesm_base::time::Civil {
        homesm_base::time::Civil::from_ms(1_795_600_000_000, 0)
    }

    #[test]
    fn crc_of_the_check_string() {
        let mut c = Crc::default();
        c.update(b"1234");
        c.update(b"56789");
        assert_eq!(c.value(), 0xCBF4_3926);
        assert_eq!(Crc::default().value(), 0);
    }

    #[test]
    fn a_file_written_as_it_streams_reads_back_entry_by_entry() {
        let mut z = Zip::new(&civil());
        let mut out = Vec::new();
        z.begin("Family/messages.json", &mut out).unwrap();
        z.write(b"{\"messages\":[", &mut out);
        z.write(b"]}", &mut out);
        z.begin("Family/messages.txt", &mut out).unwrap();
        z.write("Amy: Grüß dich\n".as_bytes(), &mut out);
        z.begin("Trip ✈/pictures/cp_a.webp", &mut out).unwrap();
        z.write(&[0u8; 70_000], &mut out);
        z.begin("empty", &mut out).unwrap();
        assert_eq!(z.entries(), 4);
        z.finish(&mut out);
        let got = unzip(&out);
        assert_eq!(
            got.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            [
                "Family/messages.json",
                "Family/messages.txt",
                "Trip ✈/pictures/cp_a.webp",
                "empty"
            ]
        );
        assert_eq!(got[0].bytes, b"{\"messages\":[]}");
        assert_eq!(got[1].bytes, "Amy: Grüß dich\n".as_bytes());
        assert_eq!(got[2].bytes.len(), 70_000);
        assert!(got[3].bytes.is_empty());
        // An empty file is one end.
        let mut out = Vec::new();
        Zip::new(&civil()).finish(&mut out);
        assert_eq!((out.len(), unzip(&out).len()), (22, 0));
    }

    #[test]
    fn a_file_holds_at_most_its_entries_and_its_bytes() {
        let mut z = Zip::new(&civil());
        let mut out = Vec::new();
        for i in 0..MAX_ENTRIES {
            z.begin(&format!("{i}"), &mut out).unwrap();
        }
        assert_eq!(z.begin("one more", &mut out), Err(Full));
        z.finish(&mut out);
        assert_eq!(unzip(&out).len(), MAX_ENTRIES);
        let mut z = Zip::new(&civil());
        assert!(z.room("a", MAX_BYTES - 200));
        assert!(!z.room("a", MAX_BYTES));
        assert!(!z.room(&"n".repeat(MAX_NAME + 1), 0));
        let mut out = Vec::new();
        z.begin("a", &mut out).unwrap();
        assert!(z.fits(1 << 20) && !z.fits(MAX_BYTES));
    }
}
