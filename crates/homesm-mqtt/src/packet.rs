//! The fifteen packets of MQTT 5 and the fourteen of MQTT 3.1.1: their fixed
//! headers, variable headers and payloads (sections 2 and 3 of both
//! specifications).

use crate::properties::{Kind, Properties};
use crate::wire::{Reader, finish, put_binary, put_string, put_u16, put_u32, put_varint, start, varint_len};
use crate::{Error, MAX_REMAINING, QoS, Version};

/// A packet, borrowing its strings and payloads from the bytes it was read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Packet<'a> {
    /// Boxed: it carries two sets of properties, and comes once per connection.
    Connect(Box<Connect<'a>>),
    ConnAck(ConnAck<'a>),
    Publish(Publish<'a>),
    PubAck(Ack<'a>),
    PubRec(Ack<'a>),
    PubRel(Ack<'a>),
    PubComp(Ack<'a>),
    Subscribe(Subscribe<'a>),
    SubAck(SubAck<'a>),
    Unsubscribe(Unsubscribe<'a>),
    UnsubAck(UnsubAck<'a>),
    PingReq,
    PingResp,
    Disconnect(Disconnect<'a>),
    /// MQTT 5 only.
    Auth(Auth<'a>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connect<'a> {
    pub version: Version,
    pub clean_start: bool,
    pub keep_alive: u16,
    pub properties: Properties<'a>,
    /// May be empty: the server then assigns one (MQTT 5) or, in 3.1.1, accepts
    /// it only with a clean session.
    pub client_id: &'a str,
    pub will: Option<Will<'a>>,
    pub username: Option<&'a str>,
    pub password: Option<&'a [u8]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Will<'a> {
    pub qos: QoS,
    pub retain: bool,
    pub properties: Properties<'a>,
    pub topic: &'a str,
    pub payload: &'a [u8],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnAck<'a> {
    pub session_present: bool,
    /// The MQTT 5 reason code, or the 3.1.1 return code.
    pub code: u8,
    pub properties: Properties<'a>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Publish<'a> {
    pub dup: bool,
    pub qos: QoS,
    pub retain: bool,
    /// Empty only in MQTT 5 with a topic alias.
    pub topic: &'a str,
    /// 0 for QoS 0.
    pub packet_id: u16,
    pub properties: Properties<'a>,
    pub payload: &'a [u8],
}

/// PUBACK, PUBREC, PUBREL or PUBCOMP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ack<'a> {
    pub packet_id: u16,
    /// 0 (success) in MQTT 3.1.1.
    pub code: u8,
    pub properties: Properties<'a>,
}

impl Ack<'_> {
    /// A successful acknowledgement with no properties.
    pub fn new(packet_id: u16) -> Ack<'static> {
        Ack {
            packet_id,
            code: 0,
            properties: Properties::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubOptions {
    pub qos: QoS,
    /// MQTT 5: do not send the subscriber its own messages.
    pub no_local: bool,
    /// MQTT 5: keep the retain flag as it was published.
    pub retain_as_published: bool,
    /// MQTT 5: 0 send retained messages, 1 only for a new subscription, 2 never.
    pub retain_handling: u8,
}

impl SubOptions {
    pub fn qos(qos: QoS) -> SubOptions {
        SubOptions {
            qos,
            no_local: false,
            retain_as_published: false,
            retain_handling: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscribeFilter<'a> {
    pub filter: &'a str,
    pub options: SubOptions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subscribe<'a> {
    pub packet_id: u16,
    pub properties: Properties<'a>,
    pub filters: Vec<SubscribeFilter<'a>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubAck<'a> {
    pub packet_id: u16,
    pub properties: Properties<'a>,
    /// One per filter, in order.
    pub codes: &'a [u8],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsubscribe<'a> {
    pub packet_id: u16,
    pub properties: Properties<'a>,
    pub filters: Vec<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsubAck<'a> {
    pub packet_id: u16,
    pub properties: Properties<'a>,
    /// MQTT 5: one per filter. MQTT 3.1.1 has none.
    pub codes: &'a [u8],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disconnect<'a> {
    /// MQTT 5; 0 (normal) in 3.1.1.
    pub code: u8,
    pub properties: Properties<'a>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Auth<'a> {
    pub code: u8,
    pub properties: Properties<'a>,
}

/// Packet types, the high four bits of the first byte.
mod ty {
    pub const CONNECT: u8 = 1;
    pub const CONNACK: u8 = 2;
    pub const PUBLISH: u8 = 3;
    pub const PUBACK: u8 = 4;
    pub const PUBREC: u8 = 5;
    pub const PUBREL: u8 = 6;
    pub const PUBCOMP: u8 = 7;
    pub const SUBSCRIBE: u8 = 8;
    pub const SUBACK: u8 = 9;
    pub const UNSUBSCRIBE: u8 = 10;
    pub const UNSUBACK: u8 = 11;
    pub const PINGREQ: u8 = 12;
    pub const PINGRESP: u8 = 13;
    pub const DISCONNECT: u8 = 14;
    pub const AUTH: u8 = 15;
}

/// The length of the whole packet at the front of `buf`: its fixed header and
/// remaining length. `Ok(None)` while the fixed header is not complete yet;
/// [`Error::TooLarge`] when the packet is longer than `max` bytes, which is
/// known from its header alone, so a reader never buffers a packet it will
/// refuse.
pub fn frame_len(buf: &[u8], max: usize) -> Result<Option<usize>, Error> {
    let Some(&first) = buf.first() else {
        return Ok(None);
    };
    if first >> 4 == 0 {
        return Err(Error::Malformed("packet type 0"));
    }
    let mut len: usize = 0;
    for i in 0..4 {
        let Some(&b) = buf.get(1 + i) else {
            return Ok(None);
        };
        len |= usize::from(b & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
            if i > 0 && b == 0 {
                return Err(Error::Malformed("remaining length not in its shortest form"));
            }
            let total = 1 + (i + 1) + len;
            if total > max {
                return Err(Error::TooLarge);
            }
            return Ok(Some(total));
        }
    }
    Err(Error::Malformed("remaining length longer than 4 bytes"))
}

/// Reads one whole packet (as [`frame_len`] measured it). `version` is the
/// connection's, `None` before its CONNECT: only CONNECT and CONNACK can be
/// read then.
pub fn decode(frame: &[u8], version: Option<Version>) -> Result<Packet<'_>, Error> {
    let mut r = Reader::new(frame);
    let first = r.u8()?;
    let len = r.varint()? as usize;
    if len != r.remaining() {
        return Err(Error::Malformed("remaining length does not match the packet"));
    }
    let kind = first >> 4;
    let flags = first & 0x0f;
    let need = |want: u8| {
        if flags == want {
            Ok(())
        } else {
            Err(Error::Malformed("reserved flags are not as MQTT says"))
        }
    };
    if kind == ty::CONNECT {
        need(0)?;
        return decode_connect(&mut r).map(|c| Packet::Connect(Box::new(c)));
    }
    // A client knows its version from the CONNECT it sent; a server learns it
    // from the CONNECT it reads. Before that, only CONNECT can be read.
    let v5 = match version {
        Some(v) => v == Version::V5,
        None => return Err(Error::Protocol("the first packet must be CONNECT")),
    };
    let packet = match kind {
        ty::CONNACK => {
            need(0)?;
            let ack_flags = r.u8()?;
            if ack_flags & 0xfe != 0 {
                return Err(Error::Malformed("CONNACK flags"));
            }
            let code = r.u8()?;
            let properties = props(&mut r, v5, Kind::ConnAck)?;
            Packet::ConnAck(ConnAck {
                session_present: ack_flags & 1 == 1,
                code,
                properties,
            })
        }
        ty::PUBLISH => Packet::Publish(decode_publish(&mut r, flags, v5)?),
        ty::PUBACK => {
            need(0)?;
            Packet::PubAck(decode_ack(&mut r, v5)?)
        }
        ty::PUBREC => {
            need(0)?;
            Packet::PubRec(decode_ack(&mut r, v5)?)
        }
        ty::PUBREL => {
            need(2)?;
            Packet::PubRel(decode_ack(&mut r, v5)?)
        }
        ty::PUBCOMP => {
            need(0)?;
            Packet::PubComp(decode_ack(&mut r, v5)?)
        }
        ty::SUBSCRIBE => {
            need(2)?;
            Packet::Subscribe(decode_subscribe(&mut r, v5)?)
        }
        ty::SUBACK => {
            need(0)?;
            let packet_id = packet_id(&mut r)?;
            let properties = props(&mut r, v5, Kind::SubAck)?;
            let codes = r.rest();
            if codes.is_empty() {
                return Err(Error::Protocol("SUBACK without a code"));
            }
            Packet::SubAck(SubAck {
                packet_id,
                properties,
                codes,
            })
        }
        ty::UNSUBSCRIBE => {
            need(2)?;
            let packet_id = packet_id(&mut r)?;
            let properties = props(&mut r, v5, Kind::Unsubscribe)?;
            let mut filters = Vec::new();
            while !r.is_empty() {
                filters.push(r.string()?);
            }
            if filters.is_empty() {
                return Err(Error::Protocol("UNSUBSCRIBE without a filter"));
            }
            Packet::Unsubscribe(Unsubscribe {
                packet_id,
                properties,
                filters,
            })
        }
        ty::UNSUBACK => {
            need(0)?;
            let packet_id = packet_id(&mut r)?;
            let properties = props(&mut r, v5, Kind::UnsubAck)?;
            let codes = if v5 { r.rest() } else { &[] };
            Packet::UnsubAck(UnsubAck {
                packet_id,
                properties,
                codes,
            })
        }
        ty::PINGREQ => {
            need(0)?;
            Packet::PingReq
        }
        ty::PINGRESP => {
            need(0)?;
            Packet::PingResp
        }
        ty::DISCONNECT => {
            need(0)?;
            let (code, properties) = reason_and_props(&mut r, v5, Kind::Disconnect)?;
            Packet::Disconnect(Disconnect { code, properties })
        }
        ty::AUTH if v5 => {
            need(0)?;
            let (code, properties) = reason_and_props(&mut r, true, Kind::Auth)?;
            Packet::Auth(Auth { code, properties })
        }
        _ => return Err(Error::Malformed("packet type not in this version")),
    };
    if !r.is_empty() {
        return Err(Error::Malformed("bytes after the end of the packet"));
    }
    Ok(packet)
}

fn props<'a>(r: &mut Reader<'a>, v5: bool, kind: Kind) -> Result<Properties<'a>, Error> {
    if v5 {
        Properties::decode(r, kind)
    } else {
        Ok(Properties::default())
    }
}

fn packet_id(r: &mut Reader<'_>) -> Result<u16, Error> {
    match r.u16()? {
        0 => Err(Error::Protocol("packet identifier 0")),
        id => Ok(id),
    }
}

/// A reason code and properties, both of which MQTT 5 lets a sender leave out
/// (DISCONNECT, AUTH): a missing code is 0.
fn reason_and_props<'a>(r: &mut Reader<'a>, v5: bool, kind: Kind) -> Result<(u8, Properties<'a>), Error> {
    if !v5 || r.is_empty() {
        return Ok((0, Properties::default()));
    }
    let code = r.u8()?;
    if r.is_empty() {
        return Ok((code, Properties::default()));
    }
    Ok((code, Properties::decode(r, kind)?))
}

fn decode_connect<'a>(r: &mut Reader<'a>) -> Result<Connect<'a>, Error> {
    let name = r.binary()?;
    let level = r.u8()?;
    match (name, level) {
        (b"MQTT", 4) | (b"MQTT", 5) => {}
        (b"MQTT", other) | (b"MQIsdp", other) => return Err(Error::UnsupportedVersion(other)),
        _ => return Err(Error::Malformed("protocol name is not MQTT")),
    }
    let version = if level == 5 { Version::V5 } else { Version::V311 };
    let v5 = version == Version::V5;
    let flags = r.u8()?;
    if flags & 0x01 != 0 {
        return Err(Error::Malformed("CONNECT's reserved flag is set"));
    }
    let clean_start = flags & 0x02 != 0;
    let will_flag = flags & 0x04 != 0;
    let will_qos = (flags >> 3) & 0x03;
    let will_retain = flags & 0x20 != 0;
    let password_flag = flags & 0x40 != 0;
    let username_flag = flags & 0x80 != 0;
    if !will_flag && (will_qos != 0 || will_retain) {
        return Err(Error::Malformed("will QoS or retain without a will"));
    }
    let will_qos = QoS::from_u8(will_qos).ok_or(Error::Malformed("will QoS 3"))?;
    if !v5 && password_flag && !username_flag {
        return Err(Error::Malformed("a password without a user name"));
    }
    let keep_alive = r.u16()?;
    let properties = props(r, v5, Kind::Connect)?;
    let client_id = r.string()?;
    let will = if will_flag {
        let properties = props(r, v5, Kind::Will)?;
        let topic = r.string()?;
        let payload = r.binary()?;
        Some(Will {
            qos: will_qos,
            retain: will_retain,
            properties,
            topic,
            payload,
        })
    } else {
        None
    };
    let username = if username_flag { Some(r.string()?) } else { None };
    let password = if password_flag { Some(r.binary()?) } else { None };
    if !r.is_empty() {
        return Err(Error::Malformed("bytes after the end of CONNECT"));
    }
    Ok(Connect {
        version,
        clean_start,
        keep_alive,
        properties,
        client_id,
        will,
        username,
        password,
    })
}

fn decode_publish<'a>(r: &mut Reader<'a>, flags: u8, v5: bool) -> Result<Publish<'a>, Error> {
    let dup = flags & 0x08 != 0;
    let qos = QoS::from_u8((flags >> 1) & 0x03).ok_or(Error::Malformed("PUBLISH with QoS 3"))?;
    let retain = flags & 0x01 != 0;
    if qos == QoS::AtMostOnce && dup {
        return Err(Error::Malformed("DUP on a QoS 0 PUBLISH"));
    }
    let topic = r.string()?;
    let packet_id = if qos == QoS::AtMostOnce { 0 } else { packet_id(r)? };
    let properties = props(r, v5, Kind::Publish)?;
    if topic.is_empty() && properties.topic_alias.is_none() {
        return Err(Error::Protocol("PUBLISH without a topic"));
    }
    let payload = r.rest();
    Ok(Publish {
        dup,
        qos,
        retain,
        topic,
        packet_id,
        properties,
        payload,
    })
}

/// PUBACK, PUBREC, PUBREL, PUBCOMP: a packet id, then in MQTT 5 a reason code
/// and properties, each of which may be left out.
fn decode_ack<'a>(r: &mut Reader<'a>, v5: bool) -> Result<Ack<'a>, Error> {
    let packet_id = packet_id(r)?;
    let (code, properties) = reason_and_props(r, v5, Kind::Ack)?;
    Ok(Ack {
        packet_id,
        code,
        properties,
    })
}

fn decode_subscribe<'a>(r: &mut Reader<'a>, v5: bool) -> Result<Subscribe<'a>, Error> {
    let packet_id = packet_id(r)?;
    let properties = props(r, v5, Kind::Subscribe)?;
    let mut filters = Vec::new();
    while !r.is_empty() {
        let filter = r.string()?;
        let o = r.u8()?;
        let reserved = if v5 { 0xc0 } else { 0xfc };
        if o & reserved != 0 {
            return Err(Error::Malformed("subscription options' reserved bits are set"));
        }
        let qos = QoS::from_u8(o & 0x03).ok_or(Error::Malformed("subscription with QoS 3"))?;
        let retain_handling = (o >> 4) & 0x03;
        if retain_handling == 3 {
            return Err(Error::Malformed("retain handling 3"));
        }
        let options = SubOptions {
            qos,
            no_local: o & 0x04 != 0,
            retain_as_published: o & 0x08 != 0,
            retain_handling,
        };
        filters.push(SubscribeFilter { filter, options });
    }
    if filters.is_empty() {
        return Err(Error::Protocol("SUBSCRIBE without a filter"));
    }
    Ok(Subscribe {
        packet_id,
        properties,
        filters,
    })
}

/// Appends one packet to `out`. Properties are written only in MQTT 5; a packet
/// MQTT 3.1.1 does not have (AUTH) is an error there.
pub fn encode(packet: &Packet<'_>, version: Version, out: &mut Vec<u8>) -> Result<(), Error> {
    let v5 = version == Version::V5;
    match packet {
        Packet::Connect(c) => encode_connect(c, out),
        Packet::ConnAck(a) => {
            let at = start(out, ty::CONNACK << 4);
            out.push(u8::from(a.session_present));
            out.push(a.code);
            if v5 {
                a.properties.encode(out)?;
            }
            finish(out, at)
        }
        Packet::Publish(p) => {
            let mut props = Vec::new();
            if v5 {
                p.properties.encode(&mut props)?;
            }
            let at = start(out, publish_first_byte(p.dup, p.qos, p.retain));
            put_string(out, p.topic)?;
            if p.qos != QoS::AtMostOnce {
                put_u16(out, p.packet_id);
            }
            out.extend_from_slice(&props);
            out.extend_from_slice(p.payload);
            finish(out, at)
        }
        Packet::PubAck(a) => encode_ack(ty::PUBACK << 4, a, v5, out),
        Packet::PubRec(a) => encode_ack(ty::PUBREC << 4, a, v5, out),
        Packet::PubRel(a) => encode_ack((ty::PUBREL << 4) | 2, a, v5, out),
        Packet::PubComp(a) => encode_ack(ty::PUBCOMP << 4, a, v5, out),
        Packet::Subscribe(s) => {
            let at = start(out, (ty::SUBSCRIBE << 4) | 2);
            put_u16(out, s.packet_id);
            if v5 {
                s.properties.encode(out)?;
            }
            for f in &s.filters {
                put_string(out, f.filter)?;
                let o = &f.options;
                let mut b = o.qos as u8;
                if v5 {
                    b |= u8::from(o.no_local) << 2
                        | u8::from(o.retain_as_published) << 3
                        | (o.retain_handling & 0x03) << 4;
                }
                out.push(b);
            }
            finish(out, at)
        }
        Packet::SubAck(s) => {
            let at = start(out, ty::SUBACK << 4);
            put_u16(out, s.packet_id);
            if v5 {
                s.properties.encode(out)?;
            }
            out.extend_from_slice(s.codes);
            finish(out, at)
        }
        Packet::Unsubscribe(u) => {
            let at = start(out, (ty::UNSUBSCRIBE << 4) | 2);
            put_u16(out, u.packet_id);
            if v5 {
                u.properties.encode(out)?;
            }
            for f in &u.filters {
                put_string(out, f)?;
            }
            finish(out, at)
        }
        Packet::UnsubAck(u) => {
            let at = start(out, ty::UNSUBACK << 4);
            put_u16(out, u.packet_id);
            if v5 {
                u.properties.encode(out)?;
                out.extend_from_slice(u.codes);
            }
            finish(out, at)
        }
        Packet::PingReq => {
            out.extend_from_slice(&[ty::PINGREQ << 4, 0]);
            Ok(())
        }
        Packet::PingResp => {
            out.extend_from_slice(&[ty::PINGRESP << 4, 0]);
            Ok(())
        }
        Packet::Disconnect(d) => {
            if !v5 || (d.code == 0 && d.properties.is_empty()) {
                out.extend_from_slice(&[ty::DISCONNECT << 4, 0]);
                return Ok(());
            }
            let at = start(out, ty::DISCONNECT << 4);
            out.push(d.code);
            if !d.properties.is_empty() {
                d.properties.encode(out)?;
            }
            finish(out, at)
        }
        Packet::Auth(a) => {
            if !v5 {
                return Err(Error::Encode("AUTH is MQTT 5 only"));
            }
            let at = start(out, ty::AUTH << 4);
            out.push(a.code);
            a.properties.encode(out)?;
            finish(out, at)
        }
    }
}

fn publish_first_byte(dup: bool, qos: QoS, retain: bool) -> u8 {
    (ty::PUBLISH << 4) | u8::from(dup) << 3 | (qos as u8) << 1 | u8::from(retain)
}

fn encode_connect(c: &Connect<'_>, out: &mut Vec<u8>) -> Result<(), Error> {
    let v5 = c.version == Version::V5;
    let at = start(out, ty::CONNECT << 4);
    put_string(out, "MQTT")?;
    out.push(c.version.level());
    let mut flags = u8::from(c.clean_start) << 1;
    if let Some(w) = &c.will {
        flags |= 0x04 | (w.qos as u8) << 3 | u8::from(w.retain) << 5;
    }
    if c.password.is_some() {
        flags |= 0x40;
    }
    if c.username.is_some() {
        flags |= 0x80;
    }
    out.push(flags);
    put_u16(out, c.keep_alive);
    if v5 {
        c.properties.encode(out)?;
    }
    put_string(out, c.client_id)?;
    if let Some(w) = &c.will {
        if v5 {
            w.properties.encode(out)?;
        }
        put_string(out, w.topic)?;
        put_binary(out, w.payload)?;
    }
    if let Some(u) = c.username {
        put_string(out, u)?;
    }
    if let Some(p) = c.password {
        put_binary(out, p)?;
    }
    finish(out, at)
}

fn encode_ack(first: u8, a: &Ack<'_>, v5: bool, out: &mut Vec<u8>) -> Result<(), Error> {
    if !v5 || (a.code == 0 && a.properties.is_empty()) {
        out.extend_from_slice(&[first, 2]);
        put_u16(out, a.packet_id);
        return Ok(());
    }
    let at = start(out, first);
    put_u16(out, a.packet_id);
    out.push(a.code);
    if !a.properties.is_empty() {
        a.properties.encode(out)?;
    }
    finish(out, at)
}

/// A PUBLISH as a broker writes it to one subscriber: the message's own parts,
/// and what differs per delivery.
#[derive(Debug, Clone, Copy)]
pub struct PublishOut<'a> {
    pub dup: bool,
    pub qos: QoS,
    pub retain: bool,
    pub topic: &'a str,
    pub packet_id: u16,
    pub payload: &'a [u8],
    /// MQTT 5: the forwarded properties, encoded once for the message by
    /// [`crate::encode_forwardable`], without a length prefix.
    pub forwarded: &'a [u8],
    /// MQTT 5: what is left of the message's expiry, in seconds.
    pub message_expiry: Option<u32>,
    /// MQTT 5: the identifiers of the subscriptions that matched.
    pub subscription_ids: &'a [u32],
    /// MQTT 5: the topic alias this delivery sets or uses; with an alias in
    /// use, `topic` is empty.
    pub topic_alias: Option<u16>,
}

fn publish_props_len(p: &PublishOut<'_>) -> usize {
    p.forwarded.len()
        + p.message_expiry.map_or(0, |_| 5)
        + p.topic_alias.map_or(0, |_| 3)
        + p.subscription_ids
            .iter()
            .map(|&v| 1 + varint_len(v))
            .sum::<usize>()
}

/// The remaining length of a [`PublishOut`] packet.
fn publish_body_len(p: &PublishOut<'_>, version: Version) -> usize {
    let mut body = 2 + p.topic.len() + p.payload.len();
    if p.qos != QoS::AtMostOnce {
        body += 2;
    }
    if version == Version::V5 {
        let props = publish_props_len(p);
        body += varint_len(u32::try_from(props).unwrap_or(u32::MAX)) + props;
    }
    body
}

/// The whole length of a [`PublishOut`] packet as [`encode_publish`] writes it,
/// to check it against a client's maximum packet size before writing it.
pub fn publish_len(p: &PublishOut<'_>, version: Version) -> usize {
    let body = publish_body_len(p, version);
    1 + varint_len(u32::try_from(body).unwrap_or(u32::MAX)) + body
}

/// Appends a PUBLISH for one subscriber, its length worked out first so the
/// payload is copied once.
pub fn encode_publish(p: &PublishOut<'_>, version: Version, out: &mut Vec<u8>) -> Result<(), Error> {
    let body = publish_body_len(p, version);
    let body = u32::try_from(body)
        .ok()
        .filter(|&b| b <= MAX_REMAINING)
        .ok_or(Error::Encode("packet longer than MQTT allows"))?;
    out.reserve(publish_len(p, version));
    out.push(publish_first_byte(p.dup, p.qos, p.retain));
    put_varint(out, body)?;
    put_string(out, p.topic)?;
    if p.qos != QoS::AtMostOnce {
        put_u16(out, p.packet_id);
    }
    if version == Version::V5 {
        let len = u32::try_from(publish_props_len(p)).map_err(|_| Error::Encode("properties"))?;
        put_varint(out, len)?;
        out.extend_from_slice(p.forwarded);
        if let Some(e) = p.message_expiry {
            out.push(0x02);
            put_u32(out, e);
        }
        for &id in p.subscription_ids {
            out.push(0x0B);
            put_varint(out, id)?;
        }
        if let Some(a) = p.topic_alias {
            out.push(0x23);
            put_u16(out, a);
        }
    }
    out.extend_from_slice(p.payload);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode_forwardable;

    fn round_trip(p: &Packet<'_>, version: Version) {
        let mut out = Vec::new();
        encode(p, version, &mut out).unwrap();
        assert_eq!(frame_len(&out, usize::MAX).unwrap(), Some(out.len()));
        let back = decode(&out, Some(version)).unwrap();
        assert_eq!(&back, p, "{version:?}");
    }

    fn both(p: &Packet<'_>) {
        round_trip(p, Version::V311);
        round_trip(p, Version::V5);
    }

    fn connect(version: Version) -> Connect<'static> {
        Connect {
            version,
            clean_start: true,
            keep_alive: 60,
            properties: Properties::default(),
            client_id: "plug-1",
            will: Some(Will {
                qos: QoS::AtLeastOnce,
                retain: true,
                properties: Properties::default(),
                topic: "tele/plug-1/LWT",
                payload: b"Offline",
            }),
            username: Some("plug"),
            password: Some(b"secret"),
        }
    }

    #[test]
    fn connect_round_trips_in_both_versions() {
        round_trip(&Packet::Connect(Box::new(connect(Version::V311))), Version::V311);
        let mut c = connect(Version::V5);
        c.properties.session_expiry_interval = Some(300);
        c.properties.receive_maximum = Some(10);
        if let Some(w) = c.will.as_mut() {
            w.properties.will_delay_interval = Some(5);
        }
        round_trip(&Packet::Connect(Box::new(c)), Version::V5);
        let bare = Connect {
            will: None,
            username: None,
            password: None,
            client_id: "",
            ..connect(Version::V311)
        };
        round_trip(&Packet::Connect(Box::new(bare)), Version::V311);
    }

    #[test]
    fn connect_is_read_without_knowing_the_version() {
        let mut out = Vec::new();
        encode(
            &Packet::Connect(Box::new(connect(Version::V5))),
            Version::V5,
            &mut out,
        )
        .unwrap();
        assert!(matches!(decode(&out, None), Ok(Packet::Connect(c)) if c.version == Version::V5));
    }

    #[test]
    fn mqtt_3_1_and_unknown_levels_are_unsupported_versions() {
        // MQIsdp, level 3.
        let mut p = vec![0x10, 0];
        p.extend_from_slice(&[
            0, 6, b'M', b'Q', b'I', b's', b'd', b'p', 3, 0x02, 0, 60, 0, 1, b'a',
        ]);
        p[1] = (p.len() - 2) as u8;
        assert_eq!(decode(&p, None), Err(Error::UnsupportedVersion(3)));
        let mut q = vec![0x10, 0, 0, 4, b'M', b'Q', b'T', b'T', 6, 0x02, 0, 60, 0, 1, b'a'];
        q[1] = (q.len() - 2) as u8;
        assert_eq!(decode(&q, None), Err(Error::UnsupportedVersion(6)));
    }

    #[test]
    fn connect_flag_rules_are_checked() {
        let base = |flags: u8| {
            let mut q = vec![0x10, 0, 0, 4, b'M', b'Q', b'T', b'T', 4, flags, 0, 60, 0, 1, b'a'];
            q[1] = (q.len() - 2) as u8;
            q
        };
        assert!(decode(&base(0x03), None).is_err(), "reserved bit");
        assert!(decode(&base(0x0A), None).is_err(), "will QoS without will");
        assert!(decode(&base(0x22), None).is_err(), "will retain without will");
        assert!(
            decode(&base(0x42), None).is_err(),
            "password without user name in 3.1.1"
        );
        assert!(decode(&base(0x02), None).is_ok());
    }

    #[test]
    fn publish_round_trips_at_every_qos() {
        for qos in [QoS::AtMostOnce, QoS::AtLeastOnce, QoS::ExactlyOnce] {
            let p = Publish {
                dup: qos != QoS::AtMostOnce,
                qos,
                retain: true,
                topic: "zigbee2mqtt/hall",
                packet_id: if qos == QoS::AtMostOnce { 0 } else { 42 },
                properties: Properties::default(),
                payload: br#"{"temperature":21.5}"#,
            };
            both(&Packet::Publish(p.clone()));
            let mut v5 = p;
            v5.properties.message_expiry_interval = Some(60);
            v5.properties.user_properties = vec![("source", "test")];
            round_trip(&Packet::Publish(v5), Version::V5);
        }
    }

    #[test]
    fn publish_rules_are_checked() {
        // QoS 3.
        assert!(decode(&[0x36, 4, 0, 1, b't', 0], Some(Version::V311)).is_err());
        // DUP at QoS 0.
        assert!(decode(&[0x38, 3, 0, 1, b't'], Some(Version::V311)).is_err());
        // Packet id 0 at QoS 1.
        assert!(decode(&[0x32, 5, 0, 1, b't', 0, 0], Some(Version::V311)).is_err());
        // No topic and no alias.
        assert!(decode(&[0x30, 3, 0, 0, 0], Some(Version::V5)).is_err());
        // An empty topic with an alias is fine in MQTT 5.
        assert!(decode(&[0x30, 6, 0, 0, 3, 0x23, 0, 1], Some(Version::V5)).is_ok());
    }

    #[test]
    fn acks_round_trip_and_use_the_short_forms() {
        for p in [
            Packet::PubAck(Ack::new(1)),
            Packet::PubRec(Ack::new(2)),
            Packet::PubRel(Ack::new(3)),
            Packet::PubComp(Ack::new(65_535)),
        ] {
            both(&p);
            let mut out = Vec::new();
            encode(&p, Version::V5, &mut out).unwrap();
            assert_eq!(out.len(), 4, "success with no properties is the short form");
        }
        let failed = Ack {
            packet_id: 9,
            code: crate::reason::NOT_AUTHORIZED,
            properties: Properties {
                reason_string: Some("not yours"),
                ..Properties::default()
            },
        };
        round_trip(&Packet::PubAck(failed.clone()), Version::V5);
        // A code with no properties: three bytes after the header.
        let no_props = Ack {
            properties: Properties::default(),
            ..failed
        };
        let mut out = Vec::new();
        encode(&Packet::PubRec(no_props.clone()), Version::V5, &mut out).unwrap();
        assert_eq!(out, [0x50, 3, 0, 9, 0x87]);
        assert_eq!(decode(&out, Some(Version::V5)).unwrap(), Packet::PubRec(no_props));
    }

    #[test]
    fn subscribe_round_trips_with_its_options() {
        let s = Subscribe {
            packet_id: 7,
            properties: Properties::default(),
            filters: vec![
                SubscribeFilter {
                    filter: "homeassistant/#",
                    options: SubOptions::qos(QoS::AtLeastOnce),
                },
                SubscribeFilter {
                    filter: "dev/+/set",
                    options: SubOptions::qos(QoS::AtMostOnce),
                },
            ],
        };
        both(&Packet::Subscribe(s.clone()));
        let mut v5 = s;
        v5.properties.subscription_identifiers = vec![12];
        v5.filters[0].options = SubOptions {
            qos: QoS::ExactlyOnce,
            no_local: true,
            retain_as_published: true,
            retain_handling: 2,
        };
        round_trip(&Packet::Subscribe(v5), Version::V5);
    }

    #[test]
    fn subscribe_rules_are_checked() {
        // No filter.
        assert!(decode(&[0x82, 2, 0, 1], Some(Version::V311)).is_err());
        // Wrong flags.
        assert!(decode(&[0x80, 6, 0, 1, 0, 1, b't', 0], Some(Version::V311)).is_err());
        // Reserved option bits in 3.1.1 (no-local is a v5 bit).
        assert!(decode(&[0x82, 6, 0, 1, 0, 1, b't', 0x04], Some(Version::V311)).is_err());
        // Retain handling 3.
        assert!(decode(&[0x82, 7, 0, 1, 0, 0, 1, b't', 0x30], Some(Version::V5)).is_err());
    }

    #[test]
    fn the_other_packets_round_trip() {
        both(&Packet::SubAck(SubAck {
            packet_id: 7,
            properties: Properties::default(),
            codes: &[0, 1, 0x80],
        }));
        both(&Packet::Unsubscribe(Unsubscribe {
            packet_id: 8,
            properties: Properties::default(),
            filters: vec!["a/b", "c/#"],
        }));
        round_trip(
            &Packet::UnsubAck(UnsubAck {
                packet_id: 8,
                properties: Properties::default(),
                codes: &[],
            }),
            Version::V311,
        );
        round_trip(
            &Packet::UnsubAck(UnsubAck {
                packet_id: 8,
                properties: Properties::default(),
                codes: &[0, 0x11],
            }),
            Version::V5,
        );
        both(&Packet::PingReq);
        both(&Packet::PingResp);
        both(&Packet::Disconnect(Disconnect {
            code: 0,
            properties: Properties::default(),
        }));
        round_trip(
            &Packet::Disconnect(Disconnect {
                code: crate::reason::SESSION_TAKEN_OVER,
                properties: Properties {
                    reason_string: Some("another client"),
                    ..Properties::default()
                },
            }),
            Version::V5,
        );
        round_trip(
            &Packet::ConnAck(ConnAck {
                session_present: true,
                code: 0,
                properties: Properties {
                    receive_maximum: Some(32),
                    ..Properties::default()
                },
            }),
            Version::V5,
        );
        round_trip(
            &Packet::ConnAck(ConnAck {
                session_present: false,
                code: 5,
                properties: Properties::default(),
            }),
            Version::V311,
        );
        round_trip(
            &Packet::Auth(Auth {
                code: 0x18,
                properties: Properties {
                    authentication_method: Some("SCRAM"),
                    ..Properties::default()
                },
            }),
            Version::V5,
        );
        assert!(
            encode(
                &Packet::Auth(Auth {
                    code: 0,
                    properties: Properties::default()
                }),
                Version::V311,
                &mut Vec::new()
            )
            .is_err()
        );
    }

    #[test]
    fn frame_len_waits_for_the_header_and_refuses_what_is_too_large() {
        assert_eq!(frame_len(&[], 100), Ok(None));
        assert_eq!(frame_len(&[0x30], 100), Ok(None));
        assert_eq!(frame_len(&[0x30, 0x80], 100), Ok(None));
        assert_eq!(frame_len(&[0x30, 0x05], 100), Ok(Some(7)));
        assert_eq!(frame_len(&[0x30, 0x80, 0x01], 1000), Ok(Some(131)));
        assert_eq!(frame_len(&[0x30, 0x80, 0x01], 100), Err(Error::TooLarge));
        assert!(frame_len(&[0x30, 0x80, 0x00], 1000).is_err());
        assert!(frame_len(&[0x30, 0xff, 0xff, 0xff, 0xff], usize::MAX).is_err());
        assert!(frame_len(&[0x00, 0x00], 100).is_err());
    }

    #[test]
    fn a_packet_must_be_exactly_as_long_as_it_says() {
        assert!(decode(&[0xc0, 0x01, 0x00], Some(Version::V311)).is_err());
        assert!(decode(&[0xc0, 0x01], Some(Version::V311)).is_err());
        assert!(decode(&[0x40, 0x03, 0, 1], Some(Version::V311)).is_err());
        // 3.1.1 PUBACK with a reason code: one byte too many.
        assert!(decode(&[0x40, 0x03, 0, 1, 0], Some(Version::V311)).is_err());
        // AUTH does not exist in 3.1.1.
        assert!(decode(&[0xf0, 0x00], Some(Version::V311)).is_err());
        // Nothing before CONNECT.
        assert!(decode(&[0xc0, 0x00], None).is_err());
    }

    #[test]
    fn encode_publish_is_exact_where_the_length_grows_a_byte() {
        for version in [Version::V311, Version::V5] {
            for n in (100..160).chain(16_300..16_420) {
                let payload = vec![0x5a; n];
                let out = PublishOut {
                    dup: false,
                    qos: QoS::AtMostOnce,
                    retain: false,
                    topic: "t",
                    packet_id: 0,
                    payload: &payload,
                    forwarded: &[],
                    message_expiry: None,
                    subscription_ids: &[],
                    topic_alias: None,
                };
                let mut buf = Vec::new();
                encode_publish(&out, version, &mut buf).unwrap();
                assert_eq!(buf.len(), publish_len(&out, version), "{n}");
                assert_eq!(frame_len(&buf, usize::MAX), Ok(Some(buf.len())), "{n}");
                let Ok(Packet::Publish(p)) = decode(&buf, Some(version)) else {
                    panic!("{n}")
                };
                assert_eq!(p.payload.len(), n);
            }
        }
    }

    #[test]
    fn encode_publish_writes_what_encode_would_and_its_length_is_exact() {
        let props = Properties {
            payload_format_indicator: Some(1),
            content_type: Some("text/plain"),
            user_properties: vec![("k", "v")],
            ..Properties::default()
        };
        let mut forwarded = Vec::new();
        encode_forwardable(&props, &mut forwarded).unwrap();
        for version in [Version::V311, Version::V5] {
            for payload in [&b""[..], &b"x"[..], &[7u8; 300][..], &[1u8; 20_000][..]] {
                let out = PublishOut {
                    dup: false,
                    qos: QoS::AtLeastOnce,
                    retain: true,
                    topic: "a/b",
                    packet_id: 5,
                    payload,
                    forwarded: &forwarded,
                    message_expiry: Some(30),
                    subscription_ids: &[3, 200],
                    topic_alias: None,
                };
                let mut buf = Vec::new();
                encode_publish(&out, version, &mut buf).unwrap();
                assert_eq!(buf.len(), publish_len(&out, version));
                let Ok(Packet::Publish(p)) = decode(&buf, Some(version)) else {
                    panic!("not a publish")
                };
                assert_eq!(
                    (p.topic, p.packet_id, p.payload, p.retain),
                    ("a/b", 5, payload, true)
                );
                if version == Version::V5 {
                    assert_eq!(p.properties.content_type, Some("text/plain"));
                    assert_eq!(p.properties.message_expiry_interval, Some(30));
                    assert_eq!(p.properties.subscription_identifiers, vec![3, 200]);
                    assert_eq!(p.properties.user_properties, vec![("k", "v")]);
                } else {
                    assert!(p.properties.is_empty());
                }
            }
        }
    }
}
