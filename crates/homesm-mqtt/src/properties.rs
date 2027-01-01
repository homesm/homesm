//! MQTT 5 properties (section 2.2.2): read with the rules of which packet may
//! carry which property, how often, and with which values; written in one
//! fixed order.

use crate::Error;
use crate::wire::{Reader, put_binary, put_string, put_u16, put_u32, put_varint, varint_len};

/// The packets (and the will) whose properties are read, as bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Connect = 1 << 0,
    ConnAck = 1 << 1,
    Publish = 1 << 2,
    Will = 1 << 3,
    /// PUBACK, PUBREC, PUBREL and PUBCOMP.
    Ack = 1 << 4,
    Subscribe = 1 << 5,
    SubAck = 1 << 6,
    Unsubscribe = 1 << 7,
    UnsubAck = 1 << 8,
    Disconnect = 1 << 9,
    Auth = 1 << 10,
}

const CONNECT: u16 = Kind::Connect as u16;
const CONNACK: u16 = Kind::ConnAck as u16;
const PUBLISH: u16 = Kind::Publish as u16;
const WILL: u16 = Kind::Will as u16;
const ACK: u16 = Kind::Ack as u16;
const SUBSCRIBE: u16 = Kind::Subscribe as u16;
const SUBACK: u16 = Kind::SubAck as u16;
const UNSUBACK: u16 = Kind::UnsubAck as u16;
const DISCONNECT: u16 = Kind::Disconnect as u16;
const AUTH: u16 = Kind::Auth as u16;
const ALL: u16 = 0x07ff;

/// Which packets may carry a property, by its identifier.
fn allowed(id: u8) -> Option<u16> {
    Some(match id {
        0x01..=0x03 | 0x08 | 0x09 => PUBLISH | WILL,
        0x0B => PUBLISH | SUBSCRIBE,
        0x11 => CONNECT | CONNACK | DISCONNECT,
        0x12 | 0x13 | 0x1A | 0x24 | 0x25 | 0x28 | 0x29 | 0x2A => CONNACK,
        0x15 | 0x16 => CONNECT | CONNACK | AUTH,
        0x17 | 0x19 => CONNECT,
        0x18 => WILL,
        0x1C => CONNACK | DISCONNECT,
        0x1F => CONNACK | ACK | SUBACK | UNSUBACK | DISCONNECT | AUTH,
        0x21 | 0x22 | 0x27 => CONNECT | CONNACK,
        0x23 => PUBLISH,
        0x26 => ALL,
        _ => return None,
    })
}

/// The properties of one packet. A property that was not sent is `None` (or
/// empty); nothing is filled in with MQTT's defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Properties<'a> {
    pub payload_format_indicator: Option<u8>,
    pub message_expiry_interval: Option<u32>,
    pub content_type: Option<&'a str>,
    pub response_topic: Option<&'a str>,
    pub correlation_data: Option<&'a [u8]>,
    /// Several only in a PUBLISH from the server; at most one in SUBSCRIBE.
    pub subscription_identifiers: Vec<u32>,
    pub session_expiry_interval: Option<u32>,
    pub assigned_client_identifier: Option<&'a str>,
    pub server_keep_alive: Option<u16>,
    pub authentication_method: Option<&'a str>,
    pub authentication_data: Option<&'a [u8]>,
    pub request_problem_information: Option<u8>,
    pub will_delay_interval: Option<u32>,
    pub request_response_information: Option<u8>,
    pub response_information: Option<&'a str>,
    pub server_reference: Option<&'a str>,
    pub reason_string: Option<&'a str>,
    pub receive_maximum: Option<u16>,
    pub topic_alias_maximum: Option<u16>,
    pub topic_alias: Option<u16>,
    pub maximum_qos: Option<u8>,
    pub retain_available: Option<u8>,
    pub user_properties: Vec<(&'a str, &'a str)>,
    pub maximum_packet_size: Option<u32>,
    pub wildcard_subscription_available: Option<u8>,
    pub subscription_identifier_available: Option<u8>,
    pub shared_subscription_available: Option<u8>,
}

/// Sets a property that may appear once.
fn once<T>(slot: &mut Option<T>, v: T) -> Result<(), Error> {
    if slot.is_some() {
        return Err(Error::Protocol("a property appears twice"));
    }
    *slot = Some(v);
    Ok(())
}

fn flag(v: u8) -> Result<u8, Error> {
    if v > 1 {
        return Err(Error::Protocol("a property that is 0 or 1 holds another value"));
    }
    Ok(v)
}

impl<'a> Properties<'a> {
    /// Reads the property length and the properties of a packet of `kind`.
    pub(crate) fn decode(r: &mut Reader<'a>, kind: Kind) -> Result<Properties<'a>, Error> {
        let len = r.varint()? as usize;
        let mut r = r.take(len)?;
        let mut p = Properties::default();
        let bit = kind as u16;
        while !r.is_empty() {
            // Identifiers are variable byte integers; every one MQTT 5 defines fits
            // one byte, so a longer one is an unknown property.
            let id = r.varint()?;
            let id = u8::try_from(id).map_err(|_| Error::Malformed("unknown property"))?;
            let mask = allowed(id).ok_or(Error::Malformed("unknown property"))?;
            if mask & bit == 0 {
                return Err(Error::Protocol("a property this packet may not carry"));
            }
            match id {
                0x01 => once(&mut p.payload_format_indicator, flag(r.u8()?)?)?,
                0x02 => once(&mut p.message_expiry_interval, r.u32()?)?,
                0x03 => once(&mut p.content_type, r.string()?)?,
                0x08 => once(&mut p.response_topic, r.string()?)?,
                0x09 => once(&mut p.correlation_data, r.binary()?)?,
                0x0B => {
                    let v = r.varint()?;
                    if v == 0 {
                        return Err(Error::Protocol("subscription identifier 0"));
                    }
                    if kind == Kind::Subscribe && !p.subscription_identifiers.is_empty() {
                        return Err(Error::Protocol("two subscription identifiers in SUBSCRIBE"));
                    }
                    p.subscription_identifiers.push(v);
                }
                0x11 => once(&mut p.session_expiry_interval, r.u32()?)?,
                0x12 => once(&mut p.assigned_client_identifier, r.string()?)?,
                0x13 => once(&mut p.server_keep_alive, r.u16()?)?,
                0x15 => once(&mut p.authentication_method, r.string()?)?,
                0x16 => once(&mut p.authentication_data, r.binary()?)?,
                0x17 => once(&mut p.request_problem_information, flag(r.u8()?)?)?,
                0x18 => once(&mut p.will_delay_interval, r.u32()?)?,
                0x19 => once(&mut p.request_response_information, flag(r.u8()?)?)?,
                0x1A => once(&mut p.response_information, r.string()?)?,
                0x1C => once(&mut p.server_reference, r.string()?)?,
                0x1F => once(&mut p.reason_string, r.string()?)?,
                0x21 => {
                    let v = r.u16()?;
                    if v == 0 {
                        return Err(Error::Protocol("receive maximum 0"));
                    }
                    once(&mut p.receive_maximum, v)?;
                }
                0x22 => once(&mut p.topic_alias_maximum, r.u16()?)?,
                0x23 => once(&mut p.topic_alias, r.u16()?)?,
                0x24 => once(&mut p.maximum_qos, flag(r.u8()?)?)?,
                0x25 => once(&mut p.retain_available, flag(r.u8()?)?)?,
                0x26 => {
                    let k = r.string()?;
                    let v = r.string()?;
                    p.user_properties.push((k, v));
                }
                0x27 => {
                    let v = r.u32()?;
                    if v == 0 {
                        return Err(Error::Protocol("maximum packet size 0"));
                    }
                    once(&mut p.maximum_packet_size, v)?;
                }
                0x28 => once(&mut p.wildcard_subscription_available, flag(r.u8()?)?)?,
                0x29 => once(&mut p.subscription_identifier_available, flag(r.u8()?)?)?,
                0x2A => once(&mut p.shared_subscription_available, flag(r.u8()?)?)?,
                _ => return Err(Error::Malformed("unknown property")),
            }
        }
        Ok(p)
    }

    /// True when no property is set.
    pub fn is_empty(&self) -> bool {
        *self == Properties::default()
    }

    /// The length of the properties, without their length prefix.
    pub(crate) fn len(&self) -> usize {
        let s = |v: &Option<&str>| v.map_or(0, |s| 3 + s.len());
        let b = |v: &Option<&[u8]>| v.map_or(0, |b| 3 + b.len());
        let n1 = |v: &Option<u8>| v.map_or(0, |_| 2);
        let n2 = |v: &Option<u16>| v.map_or(0, |_| 3);
        let n4 = |v: &Option<u32>| v.map_or(0, |_| 5);
        n1(&self.payload_format_indicator)
            + n4(&self.message_expiry_interval)
            + s(&self.content_type)
            + s(&self.response_topic)
            + b(&self.correlation_data)
            + self
                .subscription_identifiers
                .iter()
                .map(|&v| 1 + varint_len(v))
                .sum::<usize>()
            + n4(&self.session_expiry_interval)
            + s(&self.assigned_client_identifier)
            + n2(&self.server_keep_alive)
            + s(&self.authentication_method)
            + b(&self.authentication_data)
            + n1(&self.request_problem_information)
            + n4(&self.will_delay_interval)
            + n1(&self.request_response_information)
            + s(&self.response_information)
            + s(&self.server_reference)
            + s(&self.reason_string)
            + n2(&self.receive_maximum)
            + n2(&self.topic_alias_maximum)
            + n2(&self.topic_alias)
            + n1(&self.maximum_qos)
            + n1(&self.retain_available)
            + self
                .user_properties
                .iter()
                .map(|(k, v)| 5 + k.len() + v.len())
                .sum::<usize>()
            + n4(&self.maximum_packet_size)
            + n1(&self.wildcard_subscription_available)
            + n1(&self.subscription_identifier_available)
            + n1(&self.shared_subscription_available)
    }

    /// Writes the length prefix and the properties.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        let len = u32::try_from(self.len()).map_err(|_| Error::Encode("properties too long"))?;
        put_varint(out, len)?;
        let byte = |out: &mut Vec<u8>, id: u8, v: Option<u8>| {
            if let Some(v) = v {
                out.extend_from_slice(&[id, v]);
            }
        };
        let two = |out: &mut Vec<u8>, id: u8, v: Option<u16>| {
            if let Some(v) = v {
                out.push(id);
                put_u16(out, v);
            }
        };
        let four = |out: &mut Vec<u8>, id: u8, v: Option<u32>| {
            if let Some(v) = v {
                out.push(id);
                put_u32(out, v);
            }
        };
        let string = |out: &mut Vec<u8>, id: u8, v: Option<&str>| -> Result<(), Error> {
            if let Some(v) = v {
                out.push(id);
                put_string(out, v)?;
            }
            Ok(())
        };
        byte(out, 0x01, self.payload_format_indicator);
        four(out, 0x02, self.message_expiry_interval);
        string(out, 0x03, self.content_type)?;
        string(out, 0x08, self.response_topic)?;
        if let Some(v) = self.correlation_data {
            out.push(0x09);
            put_binary(out, v)?;
        }
        for &v in &self.subscription_identifiers {
            out.push(0x0B);
            put_varint(out, v)?;
        }
        four(out, 0x11, self.session_expiry_interval);
        string(out, 0x12, self.assigned_client_identifier)?;
        two(out, 0x13, self.server_keep_alive);
        string(out, 0x15, self.authentication_method)?;
        if let Some(v) = self.authentication_data {
            out.push(0x16);
            put_binary(out, v)?;
        }
        byte(out, 0x17, self.request_problem_information);
        four(out, 0x18, self.will_delay_interval);
        byte(out, 0x19, self.request_response_information);
        string(out, 0x1A, self.response_information)?;
        string(out, 0x1C, self.server_reference)?;
        string(out, 0x1F, self.reason_string)?;
        two(out, 0x21, self.receive_maximum);
        two(out, 0x22, self.topic_alias_maximum);
        two(out, 0x23, self.topic_alias);
        byte(out, 0x24, self.maximum_qos);
        byte(out, 0x25, self.retain_available);
        for (k, v) in &self.user_properties {
            out.push(0x26);
            put_string(out, k)?;
            put_string(out, v)?;
        }
        four(out, 0x27, self.maximum_packet_size);
        byte(out, 0x28, self.wildcard_subscription_available);
        byte(out, 0x29, self.subscription_identifier_available);
        byte(out, 0x2A, self.shared_subscription_available);
        Ok(())
    }
}

/// Appends the properties a broker passes on with a message unchanged (MQTT
/// 3.3.2.3): payload format, content type, response topic, correlation data and
/// user properties, without a length prefix. The message expiry, subscription
/// identifiers and topic alias differ per delivery and are written by
/// [`crate::encode_publish`].
pub fn encode_forwardable(p: &Properties<'_>, out: &mut Vec<u8>) -> Result<(), Error> {
    let f = Properties {
        payload_format_indicator: p.payload_format_indicator,
        content_type: p.content_type,
        response_topic: p.response_topic,
        correlation_data: p.correlation_data,
        user_properties: p.user_properties.clone(),
        ..Properties::default()
    };
    let mut tmp = Vec::with_capacity(f.len() + 4);
    f.encode(&mut tmp)?;
    // Drop the length prefix encode() wrote.
    let prefix = varint_len(u32::try_from(f.len()).unwrap_or(u32::MAX));
    out.extend_from_slice(tmp.get(prefix..).unwrap_or_default());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(p: &Properties<'_>, kind: Kind) {
        let mut out = Vec::new();
        p.encode(&mut out).unwrap();
        let mut r = Reader::new(&out);
        let back = Properties::decode(&mut r, kind).unwrap();
        assert!(r.is_empty());
        assert_eq!(&back, p);
    }

    #[test]
    fn every_publish_property_round_trips() {
        let p = Properties {
            payload_format_indicator: Some(1),
            message_expiry_interval: Some(3600),
            content_type: Some("application/json"),
            response_topic: Some("reply/here"),
            correlation_data: Some(b"\x00\x01"),
            subscription_identifiers: vec![1, 300, 268_435_455],
            topic_alias: Some(7),
            user_properties: vec![("a", "1"), ("a", "2")],
            ..Properties::default()
        };
        round_trip(&p, Kind::Publish);
    }

    #[test]
    fn every_connack_property_round_trips() {
        let p = Properties {
            session_expiry_interval: Some(60),
            assigned_client_identifier: Some("auto-1"),
            server_keep_alive: Some(30),
            response_information: Some("r"),
            server_reference: Some("s"),
            reason_string: Some("why"),
            receive_maximum: Some(32),
            topic_alias_maximum: Some(32),
            maximum_qos: Some(1),
            retain_available: Some(1),
            maximum_packet_size: Some(262_144),
            wildcard_subscription_available: Some(1),
            subscription_identifier_available: Some(1),
            shared_subscription_available: Some(0),
            authentication_method: Some("m"),
            authentication_data: Some(b"d"),
            ..Properties::default()
        };
        round_trip(&p, Kind::ConnAck);
    }

    fn decode(bytes: &[u8], kind: Kind) -> Result<Properties<'_>, Error> {
        Properties::decode(&mut Reader::new(bytes), kind)
    }

    #[test]
    fn a_property_the_packet_may_not_carry_is_a_protocol_error() {
        // Topic alias (0x23) in CONNECT.
        assert!(matches!(
            decode(&[3, 0x23, 0, 1], Kind::Connect),
            Err(Error::Protocol(_))
        ));
        // Will delay (0x18) in PUBLISH.
        assert!(matches!(
            decode(&[5, 0x18, 0, 0, 0, 1], Kind::Publish),
            Err(Error::Protocol(_))
        ));
    }

    #[test]
    fn a_repeated_property_or_a_bad_value_is_refused() {
        assert!(decode(&[4, 0x01, 0, 0x01, 1], Kind::Publish).is_err());
        assert!(decode(&[2, 0x01, 2], Kind::Publish).is_err());
        assert!(decode(&[3, 0x21, 0, 0], Kind::Connect).is_err());
        assert!(decode(&[5, 0x27, 0, 0, 0, 0], Kind::Connect).is_err());
        assert!(decode(&[2, 0x0B, 0], Kind::Subscribe).is_err());
        assert!(decode(&[4, 0x0B, 1, 0x0B, 2], Kind::Subscribe).is_err());
        assert_eq!(
            decode(&[4, 0x0B, 1, 0x0B, 2], Kind::Publish)
                .unwrap()
                .subscription_identifiers,
            vec![1, 2]
        );
    }

    #[test]
    fn unknown_or_cut_properties_are_malformed() {
        assert!(matches!(
            decode(&[2, 0x7f, 0], Kind::Publish),
            Err(Error::Malformed(_))
        ));
        assert!(matches!(
            decode(&[5, 0x02, 0, 0], Kind::Publish),
            Err(Error::Malformed(_))
        ));
        assert!(matches!(
            decode(&[3, 0x02, 0, 0, 0, 1], Kind::Publish),
            Err(Error::Malformed(_))
        ));
    }

    #[test]
    fn forwardable_properties_leave_out_what_differs_per_delivery() {
        let p = Properties {
            payload_format_indicator: Some(1),
            message_expiry_interval: Some(10),
            topic_alias: Some(3),
            subscription_identifiers: vec![4],
            user_properties: vec![("k", "v")],
            ..Properties::default()
        };
        let mut out = Vec::new();
        encode_forwardable(&p, &mut out).unwrap();
        assert_eq!(out, [0x01, 1, 0x26, 0, 1, b'k', 0, 1, b'v']);
    }
}
