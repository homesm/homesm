//! The messages of the Android TV Remote protocol v2 that this module
//! speaks, as Rust types for prost: pairing (port 6467) and the remote
//! (port 6466). Field numbers follow the protocol's published descriptions
//! (the `polo.proto` and `remotemessage.proto` of the Apache-2.0 client
//! `androidtvremote2`); fields this module does not use are left out, and
//! prost skips them when it reads.

#![allow(clippy::derive_partial_eq_without_eq)]

use prost::{Enumeration, Message};

// ---------------------------------------------------------------- pairing

#[derive(Clone, Copy, Debug, PartialEq, Eq, Enumeration)]
#[repr(i32)]
pub enum Status {
    Unknown = 0,
    Ok = 200,
    Error = 400,
    BadConfiguration = 401,
    BadSecret = 402,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Enumeration)]
#[repr(i32)]
pub enum EncodingType {
    Unknown = 0,
    Alphanumeric = 1,
    Numeric = 2,
    Hexadecimal = 3,
    Qrcode = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Enumeration)]
#[repr(i32)]
pub enum RoleType {
    Unknown = 0,
    Input = 1,
    Output = 2,
}

#[derive(Clone, PartialEq, Message)]
pub struct PairingMessage {
    #[prost(uint32, required, tag = "1")]
    pub protocol_version: u32,
    #[prost(enumeration = "Status", required, tag = "2")]
    pub status: i32,
    #[prost(message, optional, tag = "10")]
    pub pairing_request: Option<PairingRequest>,
    #[prost(message, optional, tag = "11")]
    pub pairing_request_ack: Option<PairingRequestAck>,
    #[prost(message, optional, tag = "20")]
    pub options: Option<Options>,
    #[prost(message, optional, tag = "30")]
    pub configuration: Option<Configuration>,
    #[prost(message, optional, tag = "31")]
    pub configuration_ack: Option<ConfigurationAck>,
    #[prost(message, optional, tag = "40")]
    pub secret: Option<Secret>,
    #[prost(message, optional, tag = "41")]
    pub secret_ack: Option<SecretAck>,
}

impl PairingMessage {
    /// A message of protocol version 2 with the status OK.
    pub fn ok() -> PairingMessage {
        PairingMessage {
            protocol_version: 2,
            status: Status::Ok as i32,
            ..Default::default()
        }
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct PairingRequest {
    #[prost(string, required, tag = "1")]
    pub service_name: String,
    #[prost(string, optional, tag = "2")]
    pub client_name: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct PairingRequestAck {
    #[prost(string, optional, tag = "1")]
    pub server_name: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Encoding {
    #[prost(enumeration = "EncodingType", required, tag = "1")]
    pub r#type: i32,
    #[prost(uint32, required, tag = "2")]
    pub symbol_length: u32,
}

#[derive(Clone, PartialEq, Message)]
pub struct Options {
    #[prost(message, repeated, tag = "1")]
    pub input_encodings: Vec<Encoding>,
    #[prost(message, repeated, tag = "2")]
    pub output_encodings: Vec<Encoding>,
    #[prost(enumeration = "RoleType", optional, tag = "3")]
    pub preferred_role: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Configuration {
    #[prost(message, required, tag = "1")]
    pub encoding: Encoding,
    #[prost(enumeration = "RoleType", required, tag = "2")]
    pub client_role: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct ConfigurationAck {}

#[derive(Clone, PartialEq, Message)]
pub struct Secret {
    #[prost(bytes = "vec", required, tag = "1")]
    pub secret: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct SecretAck {
    #[prost(bytes = "vec", required, tag = "1")]
    pub secret: Vec<u8>,
}

// ---------------------------------------------------------------- the remote

#[derive(Clone, Copy, Debug, PartialEq, Eq, Enumeration)]
#[repr(i32)]
pub enum Direction {
    Unknown = 0,
    StartLong = 1,
    EndLong = 2,
    Short = 3,
}

/// What the remote asks for and the TV allows, as bits of `code1`.
pub mod feature {
    pub const PING: i32 = 1;
    pub const KEY: i32 = 2;
    pub const IME: i32 = 4;
    pub const POWER: i32 = 32;
    pub const VOLUME: i32 = 64;
    pub const APP_LINK: i32 = 512;
}

#[derive(Clone, PartialEq, Message)]
pub struct RemoteDeviceInfo {
    #[prost(string, tag = "1")]
    pub model: String,
    #[prost(string, tag = "2")]
    pub vendor: String,
    #[prost(int32, tag = "3")]
    pub unknown1: i32,
    #[prost(string, tag = "4")]
    pub unknown2: String,
    #[prost(string, tag = "5")]
    pub package_name: String,
    #[prost(string, tag = "6")]
    pub app_version: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct RemoteConfigure {
    #[prost(int32, tag = "1")]
    pub code1: i32,
    #[prost(message, optional, tag = "2")]
    pub device_info: Option<RemoteDeviceInfo>,
}

#[derive(Clone, PartialEq, Message)]
pub struct RemoteSetActive {
    #[prost(int32, tag = "1")]
    pub active: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct RemoteError {
    #[prost(bool, tag = "1")]
    pub value: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct RemotePingRequest {
    #[prost(int32, tag = "1")]
    pub val1: i32,
    #[prost(int32, tag = "2")]
    pub val2: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct RemotePingResponse {
    #[prost(int32, tag = "1")]
    pub val1: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct RemoteKeyInject {
    #[prost(int32, tag = "1")]
    pub key_code: i32,
    #[prost(enumeration = "Direction", tag = "2")]
    pub direction: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct RemoteAppInfo {
    #[prost(string, tag = "12")]
    pub app_package: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct RemoteImeKeyInject {
    #[prost(message, optional, tag = "1")]
    pub app_info: Option<RemoteAppInfo>,
}

#[derive(Clone, PartialEq, Message)]
pub struct RemoteStart {
    #[prost(bool, tag = "1")]
    pub started: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct RemoteSetVolumeLevel {
    #[prost(string, tag = "3")]
    pub player_model: String,
    #[prost(uint32, tag = "6")]
    pub volume_max: u32,
    #[prost(uint32, tag = "7")]
    pub volume_level: u32,
    #[prost(bool, tag = "8")]
    pub volume_muted: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct RemoteAppLinkLaunchRequest {
    #[prost(string, tag = "1")]
    pub app_link: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct RemoteMessage {
    #[prost(message, optional, tag = "1")]
    pub remote_configure: Option<RemoteConfigure>,
    #[prost(message, optional, tag = "2")]
    pub remote_set_active: Option<RemoteSetActive>,
    #[prost(message, optional, tag = "3")]
    pub remote_error: Option<RemoteError>,
    #[prost(message, optional, tag = "8")]
    pub remote_ping_request: Option<RemotePingRequest>,
    #[prost(message, optional, tag = "9")]
    pub remote_ping_response: Option<RemotePingResponse>,
    #[prost(message, optional, tag = "10")]
    pub remote_key_inject: Option<RemoteKeyInject>,
    #[prost(message, optional, tag = "20")]
    pub remote_ime_key_inject: Option<RemoteImeKeyInject>,
    #[prost(message, optional, tag = "40")]
    pub remote_start: Option<RemoteStart>,
    #[prost(message, optional, tag = "50")]
    pub remote_set_volume_level: Option<RemoteSetVolumeLevel>,
    #[prost(message, optional, tag = "90")]
    pub remote_app_link_launch_request: Option<RemoteAppLinkLaunchRequest>,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    /// The bytes as the protocol has them: field 10 (a message) holding
    /// field 1 (a string), after version 2 and status 200.
    #[test]
    fn a_pairing_request_on_the_wire() {
        let m = PairingMessage {
            pairing_request: Some(PairingRequest {
                service_name: "atvremote".into(),
                client_name: Some("HomeSM".into()),
            }),
            ..PairingMessage::ok()
        };
        let b = m.encode_to_vec();
        assert_eq!(&b[..5], &[0x08, 0x02, 0x10, 0xc8, 0x01]);
        assert_eq!(b[5], 0x52, "field 10, length-delimited");
        assert_eq!(PairingMessage::decode(b.as_slice()).unwrap(), m);
    }

    #[test]
    fn a_key_press_on_the_wire() {
        let m = RemoteMessage {
            remote_key_inject: Some(RemoteKeyInject {
                key_code: 19,
                direction: Direction::Short as i32,
            }),
            ..Default::default()
        };
        assert_eq!(m.encode_to_vec(), [0x52, 0x04, 0x08, 0x13, 0x10, 0x03]);
        // An unknown field is skipped.
        let mut b = vec![0xa8, 0x01, 0x07];
        b.extend(m.encode_to_vec());
        assert_eq!(RemoteMessage::decode(b.as_slice()).unwrap(), m);
    }
}
