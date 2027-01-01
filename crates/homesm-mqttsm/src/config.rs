//! The broker's limits and settings (`docs/modules/mqttsm.md#limits`).

use std::time::Duration;

/// Every bound the broker keeps. The defaults are the documented ones; tests
/// lower them.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Clients connected at once.
    pub clients: usize,
    /// The largest packet a client may send, unless its account allows more.
    pub packet: u32,
    /// The most an account's `max_packet` may allow.
    pub packet_account_max: u32,
    pub topic_len: usize,
    pub topic_levels: usize,
    pub client_id_len: usize,
    pub subscriptions: usize,
    /// Messages and payload bytes queued for a connected client.
    pub queue_messages: usize,
    pub queue_bytes: usize,
    /// QoS 1 and 2 messages in flight to a client, at most.
    pub inflight: u16,
    /// The broker's receive maximum: QoS 2 messages from a client waiting for PUBREL.
    pub receive_maximum: u16,
    pub topic_aliases: u16,
    /// Messages and payload bytes a persistent session keeps while offline.
    pub offline_messages: usize,
    pub offline_bytes: usize,
    /// Sessions kept, connected and offline together. A client that comes
    /// with a new id each time leaves a persistent session each time.
    pub sessions: usize,
    pub session_expiry_max: u32,
    pub retained: usize,
    pub retained_bytes: usize,
    /// Messages a second a client may publish, and its burst: room for a
    /// bridge's discovery configs, all published as it starts.
    pub rate: u32,
    pub burst: u32,
    /// How long a client may stay above its rate before it is disconnected.
    pub flood_grace: Duration,
    pub keep_alive_max: u16,
    pub connect_timeout: Duration,
    /// How much a connection encodes into its write buffer before it writes.
    pub write_chunk: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            clients: 500,
            packet: 256 * 1024,
            packet_account_max: 16 * 1024 * 1024,
            topic_len: 1024,
            topic_levels: 32,
            client_id_len: 128,
            subscriptions: 128,
            queue_messages: 1000,
            queue_bytes: 1024 * 1024,
            inflight: 32,
            receive_maximum: 32,
            topic_aliases: 32,
            offline_messages: 1000,
            offline_bytes: 1024 * 1024,
            sessions: 1000,
            session_expiry_max: 7 * 24 * 3600,
            retained: 20_000,
            retained_bytes: 32 * 1024 * 1024,
            rate: 500,
            burst: 5000,
            flood_grace: Duration::from_secs(60),
            keep_alive_max: 1800,
            connect_timeout: Duration::from_secs(10),
            write_chunk: 16 * 1024,
        }
    }
}

/// The home's rules the broker enforces (`docs/modules/mqttsm.md#the-homes-rules-at-the-broker`).
#[derive(Debug, Clone)]
pub struct Rules {
    /// Retained commands are passed on but not retained.
    pub refuse_retained_commands: bool,
    /// Clients without a login are let in, with every right.
    pub anonymous: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Rules {
            refuse_retained_commands: true,
            anonymous: false,
        }
    }
}

/// True for a topic that commands a device: its last level is `set` or
/// `command`, or it starts with Tasmota's `cmnd/`.
pub(crate) fn is_command(topic: &str) -> bool {
    topic.starts_with("cmnd/") || matches!(topic.rsplit('/').next(), Some("set" | "command"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_recognised() {
        assert!(is_command("zigbee2mqtt/hall/set"));
        assert!(is_command("shellies/plug/relay/0/command"));
        assert!(is_command("cmnd/tasmota_1/POWER"));
        assert!(!is_command("zigbee2mqtt/hall"));
        assert!(!is_command("homeassistant/sensor/x/config"));
        assert!(!is_command("settings"));
    }
}
