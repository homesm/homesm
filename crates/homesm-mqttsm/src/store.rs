//! Retained messages and persistent sessions kept on disk
//! (`docs/modules/mqttsm.md#keeping-retained-messages-and-sessions`).
//!
//! `store.mqttsm` is a journal: an 8-byte header, then records, each its
//! length, a CRC-32 and its body. Changes are written in one batch every few
//! seconds, a topic that changed ten times in that time once. When the file
//! has grown to twice its last snapshot it is written afresh as a snapshot,
//! through a temporary file. Reading stops at the first record that is cut
//! off or whose CRC does not match, and the file is cut there, so a broker
//! that stopped in the middle of a write loses only what it was writing.
//!
//! A batch is written after the last whole one, not at the file's end: what
//! a write that failed (a full disk) left there is written over, or every
//! batch after it would be cut off with it. The next write after a failed
//! one is a snapshot, which has what the failed one lost.

use std::fs::{File, OpenOptions};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use homesm_mqtt::{QoS, SubOptions, Version};

const HEADER: &[u8; 8] = b"MQTTSM\x00\x01";
/// The largest record read back: a retained message of the largest packet.
const MAX_RECORD: usize = 17 * 1024 * 1024;

const TAG_RETAINED: u8 = 1;
const TAG_UNRETAINED: u8 = 2;
const TAG_SESSION: u8 = 3;
const TAG_NO_SESSION: u8 = 4;

/// One change, as written and read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Record<'a> {
    Retained {
        topic: &'a str,
        qos: QoS,
        expires_at: u64,
        forwarded: &'a [u8],
        payload: &'a [u8],
    },
    Unretained {
        topic: &'a str,
    },
    Session(StoredSession<'a>),
    NoSession {
        client_id: &'a str,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StoredSession<'a> {
    pub client_id: &'a str,
    pub version: Version,
    pub expiry: u32,
    /// When its connection ended, in seconds since 1970 (for a session that is
    /// connected when it is written: then).
    pub gone_at: u64,
    pub subs: Vec<StoredSub<'a>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StoredSub<'a> {
    pub filter: &'a str,
    pub group: Option<&'a str>,
    pub options: SubOptions,
    pub id: u32,
}

/// CRC-32 (IEEE), from a table made at compile time.
const CRC_TABLE: [u32; 256] = {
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

pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c = CRC_TABLE[((c ^ u32::from(b)) & 0xff) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    let n = u16::try_from(s.len()).unwrap_or(u16::MAX);
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(s.as_bytes().get(..usize::from(n)).unwrap_or_default());
}

fn put_blob(out: &mut Vec<u8>, b: &[u8]) {
    out.extend_from_slice(&u32::try_from(b.len()).unwrap_or(u32::MAX).to_le_bytes());
    out.extend_from_slice(b);
}

fn options_byte(o: SubOptions) -> u8 {
    o.qos as u8
        | u8::from(o.no_local) << 2
        | u8::from(o.retain_as_published) << 3
        | (o.retain_handling & 3) << 4
}

/// Appends one record, framed.
pub(crate) fn encode(rec: &Record<'_>, out: &mut Vec<u8>) {
    let mut body = Vec::with_capacity(64);
    match rec {
        Record::Retained {
            topic,
            qos,
            expires_at,
            forwarded,
            payload,
        } => {
            body.push(TAG_RETAINED);
            body.push(*qos as u8);
            body.extend_from_slice(&expires_at.to_le_bytes());
            put_str(&mut body, topic);
            put_blob(&mut body, forwarded);
            put_blob(&mut body, payload);
        }
        Record::Unretained { topic } => {
            body.push(TAG_UNRETAINED);
            put_str(&mut body, topic);
        }
        Record::Session(s) => {
            body.push(TAG_SESSION);
            put_str(&mut body, s.client_id);
            body.push(s.version.level());
            body.extend_from_slice(&s.expiry.to_le_bytes());
            body.extend_from_slice(&s.gone_at.to_le_bytes());
            body.extend_from_slice(&u16::try_from(s.subs.len()).unwrap_or(u16::MAX).to_le_bytes());
            for sub in s.subs.iter().take(usize::from(u16::MAX)) {
                put_str(&mut body, sub.filter);
                put_str(&mut body, sub.group.unwrap_or(""));
                body.push(options_byte(sub.options));
                body.extend_from_slice(&sub.id.to_le_bytes());
            }
        }
        Record::NoSession { client_id } => {
            body.push(TAG_NO_SESSION);
            put_str(&mut body, client_id);
        }
    }
    out.extend_from_slice(&u32::try_from(body.len()).unwrap_or(u32::MAX).to_le_bytes());
    out.extend_from_slice(&crc32(&body).to_le_bytes());
    out.extend_from_slice(&body);
}

/// Reads a record's body; `None` when it is not one.
pub(crate) fn decode(body: &[u8]) -> Option<Record<'_>> {
    let mut r = body;
    let mut take = |n: usize| -> Option<&[u8]> {
        if n > r.len() {
            return None;
        }
        let (head, rest) = r.split_at(n);
        r = rest;
        Some(head)
    };
    let tag = *take(1)?.first()?;
    let rec = match tag {
        TAG_RETAINED => {
            let qos = QoS::from_u8(*take(1)?.first()?)?;
            let expires_at = u64::from_le_bytes(take(8)?.try_into().ok()?);
            let tn = u16::from_le_bytes(take(2)?.try_into().ok()?);
            let topic = std::str::from_utf8(take(usize::from(tn))?).ok()?;
            let fnl = u32::from_le_bytes(take(4)?.try_into().ok()?) as usize;
            let forwarded = take(fnl)?;
            let pn = u32::from_le_bytes(take(4)?.try_into().ok()?) as usize;
            let payload = take(pn)?;
            Record::Retained {
                topic,
                qos,
                expires_at,
                forwarded,
                payload,
            }
        }
        TAG_UNRETAINED => {
            let tn = u16::from_le_bytes(take(2)?.try_into().ok()?);
            Record::Unretained {
                topic: std::str::from_utf8(take(usize::from(tn))?).ok()?,
            }
        }
        TAG_SESSION => {
            let cn = u16::from_le_bytes(take(2)?.try_into().ok()?);
            let client_id = std::str::from_utf8(take(usize::from(cn))?).ok()?;
            let version = match *take(1)?.first()? {
                4 => Version::V311,
                5 => Version::V5,
                _ => return None,
            };
            let expiry = u32::from_le_bytes(take(4)?.try_into().ok()?);
            let gone_at = u64::from_le_bytes(take(8)?.try_into().ok()?);
            let n = u16::from_le_bytes(take(2)?.try_into().ok()?);
            let mut subs = Vec::with_capacity(usize::from(n).min(256));
            for _ in 0..n {
                let fl = u16::from_le_bytes(take(2)?.try_into().ok()?);
                let filter = std::str::from_utf8(take(usize::from(fl))?).ok()?;
                let gl = u16::from_le_bytes(take(2)?.try_into().ok()?);
                let group = std::str::from_utf8(take(usize::from(gl))?).ok()?;
                let o = *take(1)?.first()?;
                let options = SubOptions {
                    qos: QoS::from_u8(o & 3)?,
                    no_local: o & 4 != 0,
                    retain_as_published: o & 8 != 0,
                    retain_handling: (o >> 4) & 3,
                };
                let id = u32::from_le_bytes(take(4)?.try_into().ok()?);
                subs.push(StoredSub {
                    filter,
                    group: (!group.is_empty()).then_some(group),
                    options,
                    id,
                });
            }
            Record::Session(StoredSession {
                client_id,
                version,
                expiry,
                gone_at,
                subs,
            })
        }
        TAG_NO_SESSION => {
            let cn = u16::from_le_bytes(take(2)?.try_into().ok()?);
            Record::NoSession {
                client_id: std::str::from_utf8(take(usize::from(cn))?).ok()?,
            }
        }
        _ => return None,
    };
    r.is_empty().then_some(rec)
}

/// What reading the file found.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Loaded {
    /// Records read.
    pub records: usize,
    /// Bytes at the end that were cut off or broken, and dropped.
    pub dropped_tail: u64,
    /// The file was not a store at all, and was kept as `.broken`.
    pub broken: bool,
}

/// The journal file and its size.
pub(crate) struct Store {
    path: PathBuf,
    /// The length of the whole batches written: where the next one goes.
    len: u64,
    snapshot_len: u64,
    /// A write failed, so the file lacks changes: a snapshot comes next.
    failed: bool,
}

impl Store {
    pub(crate) fn path_in(dir: &Path) -> PathBuf {
        dir.join("store.mqttsm")
    }

    /// Reads the file record by record, handing each to `apply`, and leaves it
    /// ready to append to. A missing file is an empty store.
    pub(crate) fn open(dir: &Path, mut apply: impl FnMut(Record<'_>)) -> Result<(Store, Loaded), String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let path = Store::path_in(dir);
        let mut loaded = Loaded::default();
        let file = match File::open(&path) {
            Ok(f) => Some(f),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        let mut valid: u64 = 0;
        if let Some(f) = file {
            let total = f.metadata().map(|m| m.len()).unwrap_or(0);
            let mut r = BufReader::new(f);
            let mut header = [0u8; 8];
            if r.read_exact(&mut header).is_err() || &header != HEADER {
                drop(r);
                let broken = path.with_extension("mqttsm.broken");
                let _ = std::fs::rename(&path, &broken);
                loaded.broken = true;
            } else {
                valid = 8;
                let mut body = Vec::new();
                loop {
                    let mut head = [0u8; 8];
                    if r.read_exact(&mut head).is_err() {
                        break;
                    }
                    let len = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
                    let crc = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
                    if len > MAX_RECORD {
                        break;
                    }
                    body.resize(len, 0);
                    if r.read_exact(&mut body).is_err() || crc32(&body) != crc {
                        break;
                    }
                    let Some(rec) = decode(&body) else { break };
                    apply(rec);
                    loaded.records += 1;
                    valid += 8 + len as u64;
                }
                loaded.dropped_tail = total.saturating_sub(valid);
            }
        }
        if valid == 0 {
            let mut f = File::create(&path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
            f.write_all(HEADER).map_err(|e| e.to_string())?;
            f.sync_all().map_err(|e| e.to_string())?;
            valid = 8;
        } else if loaded.dropped_tail > 0 {
            let f = OpenOptions::new()
                .write(true)
                .open(&path)
                .map_err(|e| e.to_string())?;
            f.set_len(valid).map_err(|e| e.to_string())?;
            f.sync_all().map_err(|e| e.to_string())?;
        }
        Ok((
            Store {
                path,
                len: valid,
                snapshot_len: valid,
                failed: false,
            },
            loaded,
        ))
    }

    /// Appends a batch of records and waits until it is on disk.
    pub(crate) fn append(&mut self, batch: &[u8]) -> std::io::Result<()> {
        if batch.is_empty() {
            return Ok(());
        }
        self.failed = true;
        let mut f = OpenOptions::new().write(true).open(&self.path)?;
        f.seek(SeekFrom::Start(self.len))?;
        f.write_all(batch)?;
        f.sync_data()?;
        self.failed = false;
        self.len += batch.len() as u64;
        Ok(())
    }

    /// True when the file should be written afresh.
    pub(crate) fn wants_snapshot(&self) -> bool {
        self.failed || self.len > 2 * self.snapshot_len + 1024 * 1024
    }

    /// Replaces the file with a snapshot (the records, without header).
    pub(crate) fn replace(&mut self, records: &[u8]) -> std::io::Result<()> {
        self.failed = true;
        let tmp = self.path.with_extension("mqttsm.tmp");
        let written = File::create(&tmp).and_then(|mut f| {
            f.write_all(HEADER)?;
            f.write_all(records)?;
            f.sync_all()
        });
        if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, &self.path)) {
            // Half a snapshot would keep a full disk full.
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        self.failed = false;
        self.len = 8 + records.len() as u64;
        self.snapshot_len = self.len;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<Record<'static>> {
        vec![
            Record::Retained {
                topic: "a/b",
                qos: QoS::AtLeastOnce,
                expires_at: 0,
                forwarded: &[1, 2],
                payload: b"21.5",
            },
            Record::Session(StoredSession {
                client_id: "plug",
                version: Version::V5,
                expiry: 3600,
                gone_at: 1_794_000_000,
                subs: vec![
                    StoredSub {
                        filter: "cmnd/plug/#",
                        group: None,
                        options: SubOptions::qos(QoS::AtLeastOnce),
                        id: 0,
                    },
                    StoredSub {
                        filter: "jobs/+",
                        group: Some("g"),
                        options: SubOptions {
                            qos: QoS::ExactlyOnce,
                            no_local: false,
                            retain_as_published: true,
                            retain_handling: 2,
                        },
                        id: 7,
                    },
                ],
            }),
            Record::Unretained { topic: "a/b" },
            Record::NoSession { client_id: "plug" },
        ]
    }

    #[test]
    fn crc32_matches_the_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn records_round_trip() {
        for rec in sample() {
            let mut out = Vec::new();
            encode(&rec, &mut out);
            let body = &out[8..];
            assert_eq!(decode(body).as_ref(), Some(&rec));
        }
        assert_eq!(decode(&[9]), None);
        assert_eq!(decode(&[TAG_UNRETAINED, 5, 0, b'a']), None);
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mqttsm-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_store_is_read_back_and_a_cut_tail_is_dropped() {
        let d = dir("tail");
        let (mut s, loaded) = Store::open(&d, |_| {}).unwrap();
        assert_eq!(loaded, Loaded::default());
        let mut batch = Vec::new();
        for rec in sample() {
            encode(&rec, &mut batch);
        }
        s.append(&batch).unwrap();
        // A record cut in the middle of its write.
        let mut half = Vec::new();
        encode(&Record::Unretained { topic: "x/y/z" }, &mut half);
        s.append(&half[..half.len() - 2]).unwrap();
        let mut seen = 0;
        let (_s, loaded) = Store::open(&d, |_| seen += 1).unwrap();
        assert_eq!((seen, loaded.records), (4, 4));
        assert_eq!(loaded.dropped_tail, (half.len() - 2) as u64);
        // Cut back: the next read finds no tail.
        let (_s, loaded) = Store::open(&d, |_| {}).unwrap();
        assert_eq!(loaded.dropped_tail, 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_batch_after_a_torn_one_is_read_back() {
        let d = dir("torn");
        let (mut s, _) = Store::open(&d, |_| {}).unwrap();
        let mut first = Vec::new();
        encode(&sample()[0], &mut first);
        s.append(&first).unwrap();
        // What a write that failed half way leaves at the file's end.
        let mut f = OpenOptions::new().append(true).open(Store::path_in(&d)).unwrap();
        f.write_all(&first[..first.len() / 2]).unwrap();
        drop(f);
        let mut second = Vec::new();
        encode(&sample()[1], &mut second);
        s.append(&second).unwrap();
        let mut seen = Vec::new();
        let (_s, _) = Store::open(&d, |r| seen.push(format!("{r:?}"))).unwrap();
        assert_eq!(seen, [format!("{:?}", sample()[0]), format!("{:?}", sample()[1])]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// `/dev/full` answers every write as a full disk does.
    #[test]
    #[cfg(target_os = "linux")]
    fn after_a_write_that_failed_a_snapshot_comes_next() {
        let d = dir("full");
        let (mut s, _) = Store::open(&d, |_| {}).unwrap();
        let path = Store::path_in(&d);
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("/dev/full", &path).unwrap();
        let mut batch = Vec::new();
        encode(&sample()[0], &mut batch);
        assert!(!s.wants_snapshot());
        assert!(s.append(&batch).is_err());
        assert!(
            s.wants_snapshot(),
            "the batch that failed is written with a snapshot"
        );
        s.replace(&batch).unwrap();
        assert!(!s.wants_snapshot());
        let mut seen = 0;
        let (_s, _) = Store::open(&d, |_| seen += 1).unwrap();
        assert_eq!(seen, 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_file_that_is_not_a_store_is_kept_aside() {
        let d = dir("broken");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(Store::path_in(&d), b"not a store").unwrap();
        let (_s, loaded) = Store::open(&d, |_| {}).unwrap();
        assert!(loaded.broken);
        assert!(d.join("store.mqttsm.broken").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_snapshot_replaces_the_journal() {
        let d = dir("snap");
        let (mut s, _) = Store::open(&d, |_| {}).unwrap();
        let mut batch = Vec::new();
        for _ in 0..3 {
            for rec in sample() {
                encode(&rec, &mut batch);
            }
        }
        s.append(&batch).unwrap();
        let mut snap = Vec::new();
        encode(&sample()[0], &mut snap);
        s.replace(&snap).unwrap();
        let mut seen = Vec::new();
        let (_s, _) = Store::open(&d, |r| seen.push(format!("{r:?}"))).unwrap();
        assert_eq!(seen.len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }
}
