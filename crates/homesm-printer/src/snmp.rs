//! SNMP's messages in BER (X.690, the part SNMP uses): GetRequest,
//! GetNextRequest and GetBulkRequest in SNMPv2c (RFC 3416, RFC 1901), and
//! GetRequest and GetNextRequest in SNMPv1 (RFC 1157), with the Response
//! to each and the value types of RFC 2578 and RFC 3416. An answer is read
//! in one pass within the limits below; any other message (a trap, a
//! report) is refused, and a value of another type is passed over.

/// Variable bindings kept from one answer, at most.
pub const MAX_BINDINGS: usize = 128;
/// Sub-identifiers of an object identifier, at most (RFC 2578, 3.5).
pub const MAX_ARCS: usize = 128;

const INTEGER: u8 = 0x02;
const OCTET_STRING: u8 = 0x04;
const NULL: u8 = 0x05;
const OBJECT_IDENTIFIER: u8 = 0x06;
const SEQUENCE: u8 = 0x30;
const IP_ADDRESS: u8 = 0x40;
const COUNTER32: u8 = 0x41;
const GAUGE32: u8 = 0x42;
const TIME_TICKS: u8 = 0x43;
const COUNTER64: u8 = 0x46;
const NO_SUCH_OBJECT: u8 = 0x80;
const NO_SUCH_INSTANCE: u8 = 0x81;
const END_OF_MIB_VIEW: u8 = 0x82;
const GET: u8 = 0xA0;
const GET_NEXT: u8 = 0xA1;
const RESPONSE: u8 = 0xA2;
const GET_BULK: u8 = 0xA5;

/// The error-status values this module acts on.
pub const TOO_BIG: i64 = 1;
pub const NO_SUCH_NAME: i64 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    V1,
    V2c,
}

impl Version {
    fn number(self) -> i64 {
        match self {
            Version::V1 => 0,
            Version::V2c => 1,
        }
    }
}

/// What a request asks. GetBulkRequest is SNMPv2c's only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pdu {
    Get,
    GetNext,
    GetBulk {
        non_repeaters: u32,
        max_repetitions: u32,
    },
}

/// One value, as far as this module reads it.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Int(i64),
    Bytes(Vec<u8>),
    Oid(Vec<u32>),
    Null,
    /// Counter32, Gauge32 (Unsigned32), TimeTicks, Counter64.
    Unsigned(u64),
    IpAddress([u8; 4]),
    NoSuchObject,
    NoSuchInstance,
    EndOfMibView,
    /// Opaque, or a type this module does not read.
    Other,
}

impl Value {
    pub fn int(&self) -> Option<i64> {
        match self {
            Value::Int(n) => Some(*n),
            Value::Unsigned(n) => i64::try_from(*n).ok(),
            _ => None,
        }
    }
    pub fn bytes(&self) -> Option<&[u8]> {
        match self {
            Value::Bytes(b) => Some(b),
            _ => None,
        }
    }
    pub fn oid(&self) -> Option<&[u32]> {
        match self {
            Value::Oid(o) => Some(o),
            _ => None,
        }
    }
}

/// An agent's Response.
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub version: i64,
    pub id: i32,
    pub error_status: i64,
    /// The binding at fault, from 1; 0 for none.
    pub error_index: i64,
    pub bindings: Vec<(Vec<u32>, Value)>,
}

fn length(out: &mut Vec<u8>, n: usize) {
    if n < 0x80 {
        out.extend(u8::try_from(n));
        return;
    }
    let b = u32::try_from(n).unwrap_or(u32::MAX).to_be_bytes();
    let skip = b.iter().take_while(|&&x| x == 0).count();
    out.extend(u8::try_from(0x80 + b.len() - skip));
    out.extend(b.get(skip..).unwrap_or_default());
}

fn tlv(out: &mut Vec<u8>, tag: u8, content: &[u8]) {
    out.push(tag);
    length(out, content.len());
    out.extend_from_slice(content);
}

/// An INTEGER in the fewest bytes of two's complement.
fn integer(out: &mut Vec<u8>, v: i64) {
    let b = v.to_be_bytes();
    let mut i = 0;
    while i < 7 {
        let (now, next) = (b[i], b[i + 1]);
        if (now == 0 && next & 0x80 == 0) || (now == 0xFF && next & 0x80 != 0) {
            i += 1;
        } else {
            break;
        }
    }
    tlv(out, INTEGER, &b[i..]);
}

fn arc(out: &mut Vec<u8>, v: u32) {
    let mut groups = [0u8; 5];
    let mut n = 0;
    let mut v = v;
    loop {
        groups[n] = (v & 0x7F) as u8;
        n += 1;
        v >>= 7;
        if v == 0 {
            break;
        }
    }
    for i in (0..n).rev() {
        out.push(groups[i] | if i > 0 { 0x80 } else { 0 });
    }
}

/// An OBJECT IDENTIFIER's content: the first two arcs as one, then each
/// in base 128.
fn oid_content(oid: &[u32]) -> Vec<u8> {
    let mut out = Vec::new();
    match oid {
        [a, b, rest @ ..] => {
            arc(&mut out, a.saturating_mul(40).saturating_add(*b));
            for x in rest {
                arc(&mut out, *x);
            }
        }
        [a] => arc(&mut out, a.saturating_mul(40)),
        [] => {}
    }
    out
}

/// A request for `oids`, each bound to NULL.
pub fn request(version: Version, community: &[u8], id: i32, pdu: Pdu, oids: &[&[u32]]) -> Vec<u8> {
    let mut list = Vec::new();
    for o in oids {
        let mut vb = Vec::new();
        tlv(&mut vb, OBJECT_IDENTIFIER, &oid_content(o));
        tlv(&mut vb, NULL, &[]);
        tlv(&mut list, SEQUENCE, &vb);
    }
    // GetBulkRequest puts non-repeaters and max-repetitions where the
    // others have error-status and error-index (RFC 3416, 3).
    let (tag, a, b) = match pdu {
        Pdu::Get => (GET, 0, 0),
        Pdu::GetNext => (GET_NEXT, 0, 0),
        Pdu::GetBulk {
            non_repeaters,
            max_repetitions,
        } => (GET_BULK, i64::from(non_repeaters), i64::from(max_repetitions)),
    };
    let mut body = Vec::new();
    integer(&mut body, i64::from(id));
    integer(&mut body, a);
    integer(&mut body, b);
    tlv(&mut body, SEQUENCE, &list);
    let mut msg = Vec::new();
    integer(&mut msg, version.number());
    tlv(&mut msg, OCTET_STRING, community);
    tlv(&mut msg, tag, &body);
    let mut out = Vec::new();
    tlv(&mut out, SEQUENCE, &msg);
    out
}

struct Reader<'a> {
    p: &'a [u8],
}

impl<'a> Reader<'a> {
    fn new(p: &'a [u8]) -> Reader<'a> {
        Reader { p }
    }

    fn is_empty(&self) -> bool {
        self.p.is_empty()
    }

    /// One element: its tag and its content. Definite lengths only, in
    /// at most four bytes; tags of one byte only, as SNMP's are.
    fn next(&mut self) -> Option<(u8, &'a [u8])> {
        let (&tag, rest) = self.p.split_first()?;
        if tag & 0x1F == 0x1F {
            return None;
        }
        let (&first, mut rest) = rest.split_first()?;
        let len = if first < 0x80 {
            usize::from(first)
        } else {
            let n = usize::from(first & 0x7F);
            if n == 0 || n > 4 {
                return None;
            }
            let b = rest.get(..n)?;
            rest = rest.get(n..)?;
            b.iter().fold(0usize, |a, &x| (a << 8) | usize::from(x))
        };
        let content = rest.get(..len)?;
        self.p = rest.get(len..)?;
        Some((tag, content))
    }

    fn expect(&mut self, tag: u8) -> Option<&'a [u8]> {
        let (t, c) = self.next()?;
        (t == tag).then_some(c)
    }
}

fn int_of(c: &[u8]) -> Option<i64> {
    let (&first, _) = c.split_first()?;
    if c.len() > 8 {
        return None;
    }
    let start: i64 = if first & 0x80 != 0 { -1 } else { 0 };
    Some(c.iter().fold(start, |v, &b| (v << 8) | i64::from(b)))
}

/// An unsigned value. One whose first bit is set without the leading zero
/// BER asks for, as some agents send it, is read as unsigned too.
fn unsigned_of(c: &[u8]) -> Option<u64> {
    let (&first, _) = c.split_first()?;
    if c.len() > 9 || (c.len() == 9 && first != 0) {
        return None;
    }
    Some(c.iter().fold(0u64, |v, &b| (v << 8) | u64::from(b)))
}

fn oid_of(c: &[u8]) -> Option<Vec<u32>> {
    let mut arcs = Vec::new();
    let mut v: u32 = 0;
    let mut open = false;
    for &b in c {
        v = v.checked_mul(128)? | u32::from(b & 0x7F);
        open = true;
        if b & 0x80 == 0 {
            if arcs.is_empty() {
                let (x, y) = match v {
                    0..=39 => (0, v),
                    40..=79 => (1, v - 40),
                    _ => (2, v - 80),
                };
                arcs.push(x);
                arcs.push(y);
            } else {
                arcs.push(v);
            }
            if arcs.len() > MAX_ARCS {
                return None;
            }
            v = 0;
            open = false;
        }
    }
    (!open && !arcs.is_empty()).then_some(arcs)
}

fn value_of(tag: u8, c: &[u8]) -> Value {
    match tag {
        INTEGER => int_of(c).map_or(Value::Other, Value::Int),
        OCTET_STRING => Value::Bytes(c.to_vec()),
        NULL => Value::Null,
        OBJECT_IDENTIFIER => oid_of(c).map_or(Value::Other, Value::Oid),
        IP_ADDRESS => <[u8; 4]>::try_from(c).map_or(Value::Other, Value::IpAddress),
        COUNTER32 | GAUGE32 | TIME_TICKS | COUNTER64 => unsigned_of(c).map_or(Value::Other, Value::Unsigned),
        NO_SUCH_OBJECT => Value::NoSuchObject,
        NO_SUCH_INSTANCE => Value::NoSuchInstance,
        END_OF_MIB_VIEW => Value::EndOfMibView,
        _ => Value::Other,
    }
}

/// Reads a Response. `None` for anything else, or for one that is not
/// well-formed.
pub fn parse(p: &[u8]) -> Option<Response> {
    let mut m = Reader::new(Reader::new(p).expect(SEQUENCE)?);
    let version = int_of(m.expect(INTEGER)?)?;
    m.expect(OCTET_STRING)?;
    let mut d = Reader::new(m.expect(RESPONSE)?);
    let id = i32::try_from(int_of(d.expect(INTEGER)?)?).ok()?;
    let error_status = int_of(d.expect(INTEGER)?)?;
    let error_index = int_of(d.expect(INTEGER)?)?;
    let mut list = Reader::new(d.expect(SEQUENCE)?);
    let mut bindings = Vec::new();
    while !list.is_empty() && bindings.len() < MAX_BINDINGS {
        let mut vb = Reader::new(list.expect(SEQUENCE)?);
        let oid = oid_of(vb.expect(OBJECT_IDENTIFIER)?)?;
        let (tag, c) = vb.next()?;
        bindings.push((oid, value_of(tag, c)));
    }
    Some(Response {
        version,
        id,
        error_status,
        error_index,
        bindings,
    })
}

/// An object identifier from its dotted form, for tests.
#[cfg(test)]
pub fn oid(s: &str) -> Vec<u32> {
    s.split('.').filter_map(|a| a.parse().ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bytes from their hexadecimal digits, spaces between them allowed.
    pub fn hex(s: &str) -> Vec<u8> {
        let digits: Vec<u8> = s.bytes().filter(u8::is_ascii_hexdigit).collect();
        digits
            .chunks(2)
            .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
            .collect()
    }

    #[test]
    fn a_get_request_is_encoded_as_rfc_3416_says() {
        // SNMPv2c, community "public", request-id 1, sysDescr.0: the
        // message SEQUENCE, version 1, the community, GetRequest-PDU [0]
        // with request-id, error-status 0, error-index 0 and one binding
        // of the name to NULL.
        let want = hex(
            // text-spaces: meant
            "30 26 02 01 01 04 06 70 75 62 6c 69 63 a0 19 02 01 01 02 01 00 02 01 00
             30 0e 30 0c 06 08 2b 06 01 02 01 01 01 00 05 00",
        );
        let got = request(Version::V2c, b"public", 1, Pdu::Get, &[&oid("1.3.6.1.2.1.1.1.0")]);
        assert_eq!(got, want);
    }

    #[test]
    fn get_next_and_get_bulk_are_encoded() {
        // SNMPv1 GetNextRequest [1], request-id 300 (two bytes), for
        // Brother's maintenance value: 2435 is 0x93 0x03 in base 128.
        let want = hex(
            // text-spaces: meant
            "30 30 02 01 00 04 06 70 75 62 6c 69 63 a1 23 02 02 01 2c 02 01 00 02 01 00
             30 17 30 15 06 11 2b 06 01 04 01 93 03 02 03 09 04 02 01 05 05 08 00 05 00",
        );
        let maintenance = oid("1.3.6.1.4.1.2435.2.3.9.4.2.1.5.5.8.0");
        assert_eq!(
            request(Version::V1, b"public", 300, Pdu::GetNext, &[&maintenance]),
            want
        );
        // SNMPv2c GetBulkRequest [5]: non-repeaters 0 and max-repetitions
        // 8 in place of error-status and error-index; two columns of the
        // Printer-MIB's supplies table.
        let want = hex(
            // text-spaces: meant
            "30 3b 02 01 01 04 06 70 75 62 6c 69 63 a5 2e 02 04 7f ff ff ff 02 01 00 02 01 08
             30 20 30 0e 06 0a 2b 06 01 02 01 2b 0b 01 01 05 05 00
                   30 0e 06 0a 2b 06 01 02 01 2b 0b 01 01 09 05 00",
        );
        let got = request(
            Version::V2c,
            b"public",
            i32::MAX,
            Pdu::GetBulk {
                non_repeaters: 0,
                max_repetitions: 8,
            },
            &[&oid("1.3.6.1.2.1.43.11.1.1.5"), &oid("1.3.6.1.2.1.43.11.1.1.9")],
        );
        assert_eq!(got, want);
        // A negative and a large integer take two's complement in the
        // fewest bytes.
        let mut out = Vec::new();
        integer(&mut out, -3);
        integer(&mut out, 128);
        integer(&mut out, -129);
        assert_eq!(out, hex("02 01 fd 02 02 00 80 02 02 ff 7f"));
    }

    /// A Response from a Brother HL-L2340DW as the `brother` library's
    /// recorded answer has it (`hl-l2340dw.json`): its maintenance value
    /// (the records and the closing 0xFF), its total pages as Counter32,
    /// its uptime as TimeTicks; and a supply level of -3, a missing
    /// object and the end of the MIB.
    fn hl_l2340dw() -> Vec<u8> {
        hex(
            // text-spaces: meant
            "30 81 bd 02 01 01 04 06 70 75 62 6c 69 63 a2 81 af 02 01 07 02 01 00 02 01 00
             30 81 a3
               30 47 06 11 2b 06 01 04 01 93 03 02 03 09 04 02 01 05 05 08 00
                  04 32 63 01 04 00 00 00 01 11 01 04 00 00 03 da 41 01 04 00 00 23 f0
                        31 01 04 00 00 00 01 6f 01 04 00 00 1d 4c 81 01 04 00 00 00 50
                        86 01 04 00 00 00 0a ff
               30 12 06 0c 2b 06 01 02 01 2b 0a 02 01 04 01 01 41 02 04 ff
               30 10 06 08 2b 06 01 02 01 01 03 00 43 04 18 a7 3d cb
               30 11 06 0c 2b 06 01 02 01 2b 0b 01 01 09 01 01 02 01 fd
               30 10 06 0c 2b 06 01 02 01 2b 0b 01 01 09 01 02 80 00
               30 0d 06 09 2b 06 01 02 01 2b 0b 01 02 82 00",
        )
    }

    #[test]
    fn a_response_is_read() {
        let r = parse(&hl_l2340dw()).unwrap();
        assert_eq!((r.version, r.id, r.error_status, r.error_index), (1, 7, 0, 0));
        assert_eq!(r.bindings.len(), 6);
        assert_eq!(r.bindings[0].0, oid("1.3.6.1.4.1.2435.2.3.9.4.2.1.5.5.8.0"));
        let b = r.bindings[0].1.bytes().unwrap();
        assert_eq!(b.len(), 7 * 7 + 1);
        assert_eq!(&b[..7], &hex("63 01 04 00 00 00 01")[..]);
        assert_eq!(b.last(), Some(&0xFF));
        assert_eq!(r.bindings[1].0, oid("1.3.6.1.2.1.43.10.2.1.4.1.1"));
        assert_eq!(r.bindings[1].1, Value::Unsigned(1279));
        assert_eq!(r.bindings[2].1, Value::Unsigned(413_613_515));
        assert_eq!(r.bindings[3].1.int(), Some(-3));
        assert_eq!(r.bindings[4].1, Value::NoSuchObject);
        assert_eq!(r.bindings[5].1, Value::EndOfMibView);
    }

    #[test]
    fn values_of_each_type_are_read() {
        let v = |s: &str| {
            let b = hex(s);
            let mut r = Reader::new(&b);
            let (t, c) = r.next().unwrap();
            value_of(t, c)
        };
        assert_eq!(v("02 01 00"), Value::Int(0));
        assert_eq!(v("02 04 ff ff ff fe"), Value::Int(-2));
        assert_eq!(v("02 03 00 bd 34"), Value::Int(48436));
        assert_eq!(v("41 05 00 ff ff ff ff"), Value::Unsigned(u64::from(u32::MAX)));
        assert_eq!(v("42 01 07"), Value::Unsigned(7));
        assert_eq!(v("46 09 00 ff ff ff ff ff ff ff ff"), Value::Unsigned(u64::MAX));
        assert_eq!(v("40 04 c0 a8 01 1e"), Value::IpAddress([192, 168, 1, 30]));
        assert_eq!(v("05 00"), Value::Null);
        assert_eq!(v("81 00"), Value::NoSuchInstance);
        assert_eq!(
            v("06 0b 2b 06 01 04 01 93 03 02 03 09 01"),
            Value::Oid(oid("1.3.6.1.4.1.2435.2.3.9.1"))
        );
        // A text longer than 127 bytes has a long-form length.
        let mut long = vec![0x04, 0x81, 0x90];
        long.extend([b'a'; 0x90]);
        let mut r = Reader::new(&long);
        let (t, c) = r.next().unwrap();
        assert_eq!(value_of(t, c).bytes().map(<[u8]>::len), Some(0x90));
        // Opaque, and integers too long or empty, are passed over.
        assert_eq!(v("44 02 9f 78"), Value::Other);
        assert_eq!(v("02 00"), Value::Other);
        assert_eq!(v("02 09 01 02 03 04 05 06 07 08 09"), Value::Other);
        assert_eq!(v("41 01 80"), Value::Unsigned(128), "without its leading zero");
        assert_eq!(v("46 09 01 00 00 00 00 00 00 00 00"), Value::Other);
    }

    #[test]
    fn bad_messages_are_refused() {
        let good = hl_l2340dw();
        assert!(parse(&[]).is_none());
        assert!(parse(&good[..good.len() - 1]).is_none(), "cut short");
        // A GetRequest is not a Response.
        let req = request(Version::V2c, b"public", 1, Pdu::Get, &[&oid("1.3.6.1.2.1.1.1.0")]);
        assert!(parse(&req).is_none());
        // An indefinite length, and a length longer than four bytes.
        assert!(parse(&hex("30 80 02 01 01 00 00")).is_none());
        assert!(parse(&hex("30 85 00 00 00 00 05")).is_none());
        // An object identifier whose last arc does not end, or overflows.
        assert_eq!(oid_of(&hex("2b 06 81")), None);
        assert_eq!(oid_of(&hex("2b 8f ff ff ff 7f")), Some(vec![1, 3, u32::MAX]));
        assert_eq!(oid_of(&hex("2b 90 80 80 80 00")), None);
        let mut many = vec![0x2b];
        many.extend([1u8; MAX_ARCS]);
        assert_eq!(oid_of(&many), None);
        // More bindings than kept: the first are read.
        let mut list = Vec::new();
        for _ in 0..MAX_BINDINGS + 10 {
            let mut vb = Vec::new();
            tlv(
                &mut vb,
                OBJECT_IDENTIFIER,
                &oid_content(&oid("1.3.6.1.2.1.1.3.0")),
            );
            tlv(&mut vb, NULL, &[]);
            tlv(&mut list, SEQUENCE, &vb);
        }
        let mut body = Vec::new();
        integer(&mut body, 9);
        integer(&mut body, 0);
        integer(&mut body, 0);
        tlv(&mut body, SEQUENCE, &list);
        let mut msg = Vec::new();
        integer(&mut msg, 1);
        tlv(&mut msg, OCTET_STRING, b"public");
        tlv(&mut msg, RESPONSE, &body);
        let mut p = Vec::new();
        tlv(&mut p, SEQUENCE, &msg);
        assert_eq!(p[1], 0x82, "a two-byte length");
        assert_eq!(parse(&p).unwrap().bindings.len(), MAX_BINDINGS);
    }
}
