//! What the module keeps in its data folder, each file written whole
//! through a temporary one and renamed into place, readable only by the
//! module's user:
//!
//! - `channels.json`: each channel's service and where its messages go (a
//!   chat, a room, a channel, addresses), and nothing secret.
//! - `secrets.json`: each channel's tokens, password, webhook address,
//!   secret header, ntfy topics and Pushover user key. It is read at start,
//!   used only to talk to the channel's own service, and never logged,
//!   shown or sent to the core.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const FILE: &str = "channels.json";
pub const SECRETS: &str = "secrets.json";

/// A secret: kept, sent to its own service, never shown or logged.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(…)")
    }
}

impl Secret {
    pub fn get(&self) -> &str {
        &self.0
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Security {
    /// TLS from the first byte (port 465).
    Tls,
    /// Plain first, then STARTTLS before anything is sent (port 587).
    Starttls,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    Post,
    Get,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyKind {
    Text,
    Json,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "service", rename_all = "snake_case")]
pub enum Service {
    Telegram {
        /// The Bot API server: `https://api.telegram.org`, or one of the
        /// person's own.
        api: String,
        chat: i64,
        /// The chat as Telegram names it: a group's title, a person's name.
        chat_name: String,
        /// The bot's user name, without `@`.
        bot: String,
    },
    Slack {
        /// The channel's id (`C0123…`), for a bot.
        channel: String,
        channel_name: String,
        team: String,
        /// Send-only through an incoming webhook: no buttons, no answers.
        webhook: bool,
    },
    Teams {
        /// The webhook's host, for the description.
        host: String,
    },
    Matrix {
        /// The client-server API's base address.
        homeserver: String,
        /// The room's id (`!abc:example.org`).
        room: String,
        room_name: String,
        /// The bot account's user id, whose own messages are not answers.
        user: String,
    },
    Email {
        host: String,
        port: u16,
        security: Security,
        user: String,
        from: String,
        to: Vec<String>,
    },
    /// A web service that rules send requests to (not a channel): its
    /// address and secret header are secrets.
    Api {
        /// The address's host, for the description.
        host: String,
    },
    Webhook {
        method: Method,
        body: BodyKind,
        /// For a JSON body: the field that carries the text, and the one
        /// for the title (the title goes before the text when none).
        text_field: String,
        title_field: Option<String>,
        /// A header that is not secret, as `Name: value`.
        header: Option<String>,
        /// The longest text the address takes, in characters.
        max_length: usize,
        /// The address's host, for the description.
        host: String,
    },
    Ntfy {
        /// The server's address: `https://ntfy.sh`, or one of the person's
        /// own. The topics are secrets: on a public server, whoever knows a
        /// topic's name reads it.
        server: String,
        /// The login's user name, with a password; empty for an access
        /// token or no login.
        user: String,
        /// Tags every message carries.
        tags: Vec<String>,
        /// Buttons are ntfy's, and their answers come back through the
        /// reply topic; otherwise they are written out.
        answers: bool,
    },
    Pushover {
        /// The devices messages go to, separated by commas; empty for all
        /// of the user's.
        device: String,
        /// Important messages go as emergencies (priority 2), repeated
        /// until someone acknowledges them; otherwise with priority 1.
        emergency: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Channel {
    pub id: String,
    #[serde(flatten)]
    pub service: Service,
}

/// A channel's secrets. Every field is empty where the service has none.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Secrets {
    /// A Telegram bot's token, a Slack bot token, a Matrix access token, an
    /// ntfy access token, a Pushover application's token.
    #[serde(default, skip_serializing_if = "Secret::is_empty")]
    pub token: Secret,
    /// A Slack app-level token, for Socket Mode.
    #[serde(default, skip_serializing_if = "Secret::is_empty")]
    pub app_token: Secret,
    /// A webhook's address: Teams, Slack's incoming webhook, a web request.
    #[serde(default, skip_serializing_if = "Secret::is_empty")]
    pub url: Secret,
    /// An email login's password, an ntfy login's.
    #[serde(default, skip_serializing_if = "Secret::is_empty")]
    pub password: Secret,
    /// A web request's secret header, as `Name: value`.
    #[serde(default, skip_serializing_if = "Secret::is_empty")]
    pub header: Secret,
    /// The ntfy topic messages are published to.
    #[serde(default, skip_serializing_if = "Secret::is_empty")]
    pub topic: Secret,
    /// The ntfy topic the buttons' answers come back on.
    #[serde(default, skip_serializing_if = "Secret::is_empty")]
    pub reply_topic: Secret,
    /// A Pushover user's (or group's) key.
    #[serde(default, skip_serializing_if = "Secret::is_empty")]
    pub user_key: Secret,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Store {
    pub format: u32,
    pub channels: Vec<Channel>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SecretStore {
    pub format: u32,
    pub secrets: BTreeMap<String, Secrets>,
}

fn read<T: serde::de::DeserializeOwned + Default>(dir: &Path, name: &str) -> Result<Option<T>, String> {
    match std::fs::read(dir.join(name)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| format!("{name} cannot be read: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{name} cannot be read: {e}")),
    }
}

/// The channels and their secrets. A channel without secrets is kept (its
/// service then refuses it, and the health says so).
pub fn load(dir: &Path) -> Result<(Store, SecretStore), String> {
    let store: Store = read(dir, FILE)?.unwrap_or(Store {
        format: 1,
        channels: Vec::new(),
    });
    if store.format != 1 {
        return Err(format!(
            "{FILE} is of format {}, which this version does not know",
            store.format
        ));
    }
    let secrets: SecretStore = read(dir, SECRETS)?.unwrap_or(SecretStore {
        format: 1,
        secrets: BTreeMap::new(),
    });
    if secrets.format != 1 {
        return Err(format!(
            "{SECRETS} is of format {}, which this version does not know",
            secrets.format
        ));
    }
    Ok((store, secrets))
}

/// Writes both files: the secrets first, so that a channel is never kept
/// without them.
pub fn save(dir: &Path, s: &Store, secrets: &SecretStore) -> std::io::Result<()> {
    homesm_modkit::files::write_private(
        dir,
        SECRETS,
        &serde_json::to_vec_pretty(secrets).map_err(std::io::Error::other)?,
    )?;
    homesm_modkit::files::write_private(
        dir,
        FILE,
        &serde_json::to_vec_pretty(s).map_err(std::io::Error::other)?,
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn channels_round_trip_and_secrets_stay_apart() {
        let dir = std::env::temp_dir().join(format!("homesm-messages-store-{}", homesm_base::ids::random(8)));
        std::fs::create_dir_all(&dir).unwrap();
        let (s, k) = load(&dir).unwrap();
        assert!(s.channels.is_empty() && k.secrets.is_empty());
        let s = Store {
            format: 1,
            channels: vec![
                Channel {
                    id: "telegram_a".into(),
                    service: Service::Telegram {
                        api: "https://api.telegram.org".into(),
                        chat: -100123,
                        chat_name: "Family".into(),
                        bot: "home_bot".into(),
                    },
                },
                Channel {
                    id: "email_b".into(),
                    service: Service::Email {
                        host: "mail.example.org".into(),
                        port: 465,
                        security: Security::Tls,
                        user: "home@example.org".into(),
                        from: "home@example.org".into(),
                        to: vec!["amy@example.org".into()],
                    },
                },
                Channel {
                    id: "ntfy_c".into(),
                    service: Service::Ntfy {
                        server: "https://ntfy.sh".into(),
                        user: String::new(),
                        tags: vec!["house".into()],
                        answers: true,
                    },
                },
            ],
        };
        let mut k = SecretStore {
            format: 1,
            secrets: BTreeMap::new(),
        };
        k.secrets.insert(
            "telegram_a".into(),
            Secrets {
                token: Secret("123:SECRET-TOKEN".into()),
                ..Default::default()
            },
        );
        k.secrets.insert(
            "email_b".into(),
            Secrets {
                password: Secret("SECRET-PASSWORD".into()),
                ..Default::default()
            },
        );
        k.secrets.insert(
            "ntfy_c".into(),
            Secrets {
                topic: Secret("SECRET-TOPIC".into()),
                reply_topic: Secret("SECRET-REPLY".into()),
                ..Default::default()
            },
        );
        save(&dir, &s, &k).unwrap();
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(
            text.contains("\"service\": \"telegram\"") && !text.contains("SECRET"),
            "{text}"
        );
        let (s2, k2) = load(&dir).unwrap();
        assert_eq!(s2.channels, s.channels);
        assert_eq!(k2.secrets, k.secrets);
        assert!(!format!("{k:?}").contains("SECRET"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for f in [FILE, SECRETS] {
                let mode = std::fs::metadata(dir.join(f)).unwrap().permissions().mode();
                assert_eq!(mode & 0o077, 0, "only its own user reads {f}");
            }
        }
        std::fs::write(dir.join(FILE), b"{broken").unwrap();
        assert!(load(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
