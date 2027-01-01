//! The set-up flows' forms, what is read from them, and the checks that
//! run before a channel is kept: each logs in, and sends a first message so
//! that the person sees it arrive.

use homesm_modkit::https::{Client, is_loopback, parse_url};
use homesm_protocol::{Choice, Step};
use serde_json::{Map, Value, json};

use crate::net::SendError;
use crate::store::{BodyKind, Method, Secret, Secrets, Security, Service, Store};
use crate::text::{Importance, Message};
use crate::{
    FlowState, NewChannel, SetupOutcome, Urls, WELCOME, email, matrix, ntfy, pushover, slack, teams,
    telegram, webhook,
};

/// A step that waits without a measure of how far it is.
pub fn waiting(title: &str, text: &str) -> Step {
    let mut s = Step::progress(title, Some(text.to_owned()), 0.0);
    s.progress = None;
    s
}

pub fn waiting_for_start(bot: &str) -> Step {
    waiting(
        "Send /start to the bot",
        &format!(
            "In Telegram, open the chat with @{bot} and send /start; for a group, add @{bot} to the group and send /start@{bot} there. The first chat to do so gets the messages. Waiting up to 10 minutes."
        ),
    )
}

fn given(values: &Map<String, Value>, k: &str) -> Option<Value> {
    values.get(k).filter(|v| !v.is_null()).cloned()
}

fn field(title: &str, description: &str, min: u32, max: u32) -> Value {
    json!({ "type": "string", "title": title, "minLength": min, "maxLength": max, "description": description })
}

fn secret(title: &str, description: &str, max: u32) -> Value {
    json!({ "type": "string", "title": title, "format": "password", "minLength": 1, "maxLength": max, "description": description })
}

/// The form of a flow; `values` are what the person gave, kept when it is
/// shown again with what was wrong. Secrets are never given back.
pub fn step(state: &FlowState, note: Option<String>, values: &Map<String, Value>) -> Step {
    let name = |default: &str| {
        let mut f = field(
            "Name",
            "What HomeSM calls this channel, such as Family chat.",
            1,
            60,
        );
        f["default"] = given(values, "name").unwrap_or_else(|| json!(default));
        f
    };
    let keep = |mut f: Value, k: &str, default: Value| {
        f["default"] = given(values, k).unwrap_or(default);
        f
    };
    let form = |title: &str, text: &str, order: &[&str], props: Value| {
        let required: Vec<&str> = order
            .iter()
            .copied()
            .filter(|k| {
                ![
                    "api",
                    "title_field",
                    "header",
                    "secret_header",
                    "user",
                    "password",
                    "access_token",
                    "tags",
                    "device",
                ]
                .contains(k)
            })
            .collect();
        Step::form(
            title,
            Some(note.clone().unwrap_or_else(|| text.to_owned())),
            json!({ "type": "object", "required": required, "order": order, "properties": props }),
        )
    };
    match state {
        FlowState::Telegram => form(
            "A Telegram chat",
            "In Telegram, send /newbot to @BotFather, give the bot a name, and copy the token it shows. For a group, add the bot to the group as well. Messages come with their buttons, and presses and replies come back. It needs the internet.",
            &["name", "token", "api"],
            json!({
                "name": name("Telegram"),
                "token": secret("The bot's token", "Such as 123456789:AAE…, from BotFather. Kept only in this module's data folder.", 100),
                "api": keep(field("Bot API server", "Leave it as it is unless you run a Bot API server of your own.", 8, 200), "api", json!(telegram::API)),
            }),
        ),
        FlowState::SlackChoose => Step::choice(
            "A Slack channel",
            Some(note.unwrap_or_else(|| "How HomeSM reaches the channel. It needs the internet.".into())),
            vec![
                Choice::new("app", "A Slack app, with buttons").text("A bot token and an app-level token with Socket Mode: presses come back, and no address of this home is needed."),
                Choice::new("webhook", "An incoming webhook").text("One address; messages only, with their buttons written out."),
            ],
        ),
        FlowState::SlackBot => form(
            "A Slack app",
            "At api.slack.com/apps, create an app for the workspace. Under OAuth & Permissions add the bot scope chat:write and install the app; copy the Bot User OAuth Token. Turn on Socket Mode and make an app-level token with connections:write. Under Interactivity & Shortcuts, turn interactivity on. Then invite the app to the channel with /invite.",
            &["name", "token", "app_token", "channel"],
            json!({
                "name": name("Slack"),
                "token": secret("Bot token", "Begins with xoxb-. Kept only in this module's data folder.", 200),
                "app_token": secret("App-level token", "Begins with xapp-, for Socket Mode.", 200),
                "channel": keep(field("Channel", "Its name, such as #home, or its id from the channel's details.", 2, 80), "channel", json!("#")),
            }),
        ),
        FlowState::SlackWebhook => form(
            "A Slack incoming webhook",
            "At api.slack.com/apps, create an app, turn on Incoming Webhooks, add one for the channel and copy its address. Messages go there with their buttons written out; nothing comes back.",
            &["name", "url"],
            json!({
                "name": name("Slack"),
                "url": secret("Webhook address", "Begins with https://hooks.slack.com/. It is a secret: kept only in this module's data folder.", 500),
            }),
        ),
        FlowState::Teams => form(
            "A Microsoft Teams channel",
            "In Teams, open the channel's menu (…), choose Workflows, pick \"Send webhook alerts to a channel\", and copy the address it gives when it is saved. Messages go there as cards with their buttons written out; Teams cannot send answers back to a home without a public address.",
            &["name", "url"],
            json!({
                "name": name("Teams"),
                "url": secret("Workflow's address", "The HTTP POST address the workflow shows. It is a secret: kept only in this module's data folder.", 1000),
            }),
        ),
        FlowState::Matrix => form(
            "An Element (Matrix) room",
            "Make an account for HomeSM on any Matrix server (in Element: Settings, Help & About, Access Token), invite it to the room, and give the room's address. The room must be without end-to-end encryption: HomeSM does not encrypt. Replies with a button's number or words come back.",
            &["name", "server", "token", "room"],
            json!({
                "name": name("Element"),
                "server": keep(field("Homeserver", "Such as matrix.org, or the address of your own server.", 3, 200), "server", json!("matrix.org")),
                "token": secret("Access token", "The token of the account HomeSM writes as. Kept only in this module's data folder.", 500),
                "room": keep(field("Room", "Its address (#home:matrix.org) or its id (!abc…:matrix.org).", 3, 255), "room", json!("")),
            }),
        ),
        FlowState::Email => form(
            "Email",
            "Messages go through your own mail server, as your email program sends them, always encrypted. Nothing comes back.",
            &["name", "server", "security", "port", "user", "password", "from", "to"],
            json!({
                "name": name("Email"),
                "server": keep(field("Mail server", "Its outgoing (SMTP) server, such as smtp.example.org.", 3, 200), "server", json!("")),
                "security": { "type": "string", "title": "Encryption", "enum": ["tls", "starttls"],
                              "default": given(values, "security").unwrap_or(json!("tls")),
                              "description": "tls: encrypted from the start (port 465). starttls: encrypted after the greeting (port 587)." },
                "port": { "type": "integer", "title": "Port", "minimum": 1, "maximum": 65535,
                          "default": given(values, "port").unwrap_or(json!(465)) },
                "user": keep(field("User name", "The login, often the address itself.", 0, 200), "user", json!("")),
                "password": json!({ "type": "string", "title": "Password", "format": "password", "maxLength": 200,
                                    "description": "Kept only in this module's data folder. An app password where the mail service asks for one." }),
                "from": keep(field("From", "The address messages come from.", 3, 254), "from", json!("")),
                "to": keep(field("To", "Where they go: up to 10 addresses, separated by commas.", 3, 2600), "to", json!("")),
            }),
        ),
        FlowState::WebService => form(
            "A web service for rules",
            "A service rules send their own web requests to, with the step \"Send a web request\": a method, the address after this one, headers and a body with values of the home. The address and a secret header stay here; the rule names only what comes after the address.",
            &["name", "url", "secret_header"],
            json!({
                "name": name("Web service"),
                "url": secret("Address", "Where every request begins, such as https://api.example.com/v1; http:// for a service at home (then it and the headers travel unencrypted on the home network). It is a secret: kept only in this module's data folder.", 2000),
                "secret_header": json!({ "type": "string", "title": "Secret header", "format": "password", "maxLength": 1100,
                                         "description": "Sent with every request, such as Authorization: Bearer …; kept only in this module's data folder." }),
            }),
        ),
        FlowState::Webhook => form(
            "A web request",
            "For anything with a webhook: Discord, Gotify, a service of your own. A POST carries the message as text or JSON; a GET carries it in the address, where {title} and {text} are put in. Nothing comes back.",
            &["name", "url", "method", "body", "text_field", "title_field", "header", "secret_header", "max_length"],
            json!({
                "name": name("Web request"),
                "url": secret("Address", "https://…, or http:// for a service at home (then it and the headers travel unencrypted on the home network). It is a secret: kept only in this module's data folder.", 2000),
                "method": { "type": "string", "title": "Method", "enum": ["post", "get"], "default": given(values, "method").unwrap_or(json!("post")) },
                "body": { "type": "string", "title": "Body", "enum": ["json", "text"], "default": given(values, "body").unwrap_or(json!("json")),
                          "description": "For a POST: JSON, or the message as plain text." },
                "text_field": keep(field("Text field", "The JSON field for the text: content for Discord, message for Gotify.", 1, 64), "text_field", json!("text")),
                "title_field": keep(field("Title field", "The JSON field for the title; without one the title goes before the text.", 0, 64), "title_field", json!("")),
                "header": keep(field("Header", "One header that is not secret, as Name: value.", 0, 1100), "header", json!("")),
                "secret_header": json!({ "type": "string", "title": "Secret header", "format": "password", "maxLength": 1100,
                                         "description": "Such as Authorization: Bearer …; kept only in this module's data folder." }),
                "max_length": { "type": "integer", "title": "Longest text", "minimum": 100, "maximum": 4000,
                                "default": given(values, "max_length").unwrap_or(json!(4000)),
                                "description": "In characters: 2000 for Discord. Longer messages are cut." },
            }),
        ),
        FlowState::Ntfy => {
            // A long random name is offered for each topic; the code opens
            // the topic on the phone, to subscribe before going on.
            let server = given(values, "server")
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_else(|| ntfy::SERVER.to_owned());
            let topic = given(values, "topic")
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_else(ntfy::new_topic);
            let topic_field = |title: &str, description: &str, k: &str, default: String| {
                let mut f = keep(field(title, description, 1, 64), k, json!(default));
                f["pattern"] = json!("^[-_A-Za-z0-9]+$");
                f
            };
            let step = form(
                "An ntfy topic",
                "In the ntfy app, subscribe to the topic below on the server below (the code opens it on the phone), then go on: HomeSM publishes a first message there. On ntfy.sh anyone who knows a topic's name can read it, so keep the long random name, or one as hard to guess. The buttons' answers come back through the reply topic, another such name. It needs the internet.",
                &["name", "server", "topic", "reply_topic", "access_token", "user", "password", "tags"],
                json!({
                    "name": name("ntfy"),
                    "server": keep(field("Server", "https://ntfy.sh, or the address of your own ntfy server.", 8, 200), "server", json!(ntfy::SERVER)),
                    "topic": topic_field("Topic", "Where messages go: up to 64 letters, digits, - and _. Shown only here; kept only in this module's data folder.", "topic", topic.clone()),
                    "reply_topic": topic_field("Reply topic", "Where the buttons' answers come back. On a server with logins, allow everyone to write to it (ntfy access everyone <topic> write-only).", "reply_topic", ntfy::new_topic()),
                    "access_token": json!({ "type": "string", "title": "Access token", "format": "password", "maxLength": 100,
                                            "description": "For a protected topic: tk_…, from the server's account page or ntfy token add. Or give a user name and password instead." }),
                    "user": keep(field("User name", "For a protected topic, with its password.", 0, 100), "user", json!("")),
                    "password": json!({ "type": "string", "title": "Password", "format": "password", "maxLength": 200,
                                        "description": "Kept only in this module's data folder." }),
                    "tags": keep(field("Tags", "Up to 5, separated by commas, such as house. A tag that is an emoji's name shows as the emoji.", 0, 170), "tags", json!("")),
                }),
            );
            step.with_qr(
                format!("{}/{topic}", server.trim_end_matches('/')),
                "Scan with the phone to open the topic",
            )
        }
        FlowState::Pushover => form(
            "Pushover",
            "At pushover.net, log in and copy your user key. Then create an application (Your Applications, Create an Application/API Token) and copy its API token. Messages come with their buttons written out. It needs the internet.",
            &["name", "app_token", "user_key", "device", "important"],
            json!({
                "name": name("Pushover"),
                "app_token": secret("Application's API token", "30 letters and digits. Kept only in this module's data folder.", 30),
                "user_key": secret("User key", "30 letters and digits, shown on pushover.net once you are logged in; a group's key works too.", 30),
                "device": keep(field("Devices", "Leave it empty for all your devices, or name up to 5, separated by commas.", 0, 140), "device", json!("")),
                "important": { "type": "string", "title": "Important messages", "enum": ["high", "emergency"],
                               "default": given(values, "important").unwrap_or(json!("high")),
                               "description": "high: once, past quiet hours. emergency: repeated every 60 s for 30 minutes until someone acknowledges it; the acknowledgement answers." },
            }),
        ),
        FlowState::Checking(_, title) => waiting(title, "This takes a few seconds."),
        FlowState::TelegramWaiting { bot, .. } => waiting_for_start(bot),
        FlowState::Again(form) => step(form, note, values),
    }
}

fn text(input: &Map<String, Value>, key: &str) -> String {
    match input.get(key) {
        Some(Value::String(s)) => s.trim().to_owned(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn name_of(input: &Map<String, Value>) -> Result<String, String> {
    let n = text(input, "name");
    if n.is_empty() || n.chars().count() > 60 {
        return Err("Give it a name of up to 60 characters.".into());
    }
    Ok(n)
}

/// An address the module may send a secret to: HTTPS, or HTTP to this
/// machine (a Bot API server of one's own, a test).
fn secure_address(url: &str, what: &str) -> Result<String, String> {
    let url = url.trim().trim_end_matches('/').to_owned();
    let u = parse_url(&url).map_err(|e| format!("The {what} cannot be read: {e}."))?;
    if !u.tls && !is_loopback(&u.host) {
        return Err(format!("The {what} must begin with https://."));
    }
    Ok(url)
}

/// What a form gave, ready to be checked.
pub enum Check {
    Telegram {
        name: String,
        api: String,
        token: String,
    },
    SlackBot {
        name: String,
        token: String,
        app_token: String,
        channel: String,
    },
    SlackWebhook {
        name: String,
        url: String,
    },
    Teams {
        name: String,
        url: String,
    },
    Matrix {
        name: String,
        server: String,
        token: String,
        room: String,
    },
    Email {
        name: String,
        host: String,
        port: u16,
        security: Security,
        user: String,
        password: String,
        from: String,
        to: Vec<String>,
    },
    WebService {
        name: String,
        url: String,
        secret_header: Option<String>,
    },
    Webhook {
        name: String,
        url: String,
        method: Method,
        body: BodyKind,
        text_field: String,
        title_field: Option<String>,
        header: Option<String>,
        secret_header: Option<String>,
        max_length: usize,
    },
    Ntfy {
        name: String,
        server: String,
        topic: String,
        reply_topic: String,
        token: String,
        user: String,
        password: String,
        tags: Vec<String>,
    },
    Pushover {
        name: String,
        token: String,
        user_key: String,
        device: String,
        emergency: bool,
    },
}

/// Reads a form; an error is the note the form is shown again with.
pub fn read(state: &FlowState, input: &Map<String, Value>, store: &Store) -> Result<Check, String> {
    let name = name_of(input)?;
    let one_line = |k: &str, what: &str| -> Result<String, String> {
        let v = text(input, k);
        if v.is_empty() || v.chars().any(char::is_control) {
            return Err(format!("Give the {what}."));
        }
        Ok(v)
    };
    match state {
        FlowState::Telegram => {
            let token = one_line("token", "bot's token")?;
            let (id, rest) = token.split_once(':').unwrap_or_default();
            if id.is_empty()
                || !id.bytes().all(|b| b.is_ascii_digit())
                || rest.len() < 20
                || !rest
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                || token.len() > 100
            {
                return Err(
                    "Paste the token as BotFather shows it: digits, a colon, then letters and digits.".into(),
                );
            }
            let api = match text(input, "api") {
                a if a.is_empty() => telegram::API.to_owned(),
                a => secure_address(&a, "Bot API server's address")?,
            };
            Ok(Check::Telegram { name, api, token })
        }
        FlowState::SlackBot => {
            let token = one_line("token", "bot token")?;
            let app_token = one_line("app_token", "app-level token")?;
            if !token.starts_with("xoxb-") {
                return Err("The bot token begins with xoxb-: copy the Bot User OAuth Token.".into());
            }
            if !app_token.starts_with("xapp-") {
                return Err("The app-level token begins with xapp-: make one under Basic Information, App-Level Tokens.".into());
            }
            let channel = one_line("channel", "channel")?;
            let bare = channel.trim_start_matches('#');
            if bare.is_empty()
                || bare.len() > 80
                || !bare
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            {
                return Err("Give the channel's name, such as #home, or its id.".into());
            }
            Ok(Check::SlackBot {
                name,
                token,
                app_token,
                channel,
            })
        }
        FlowState::SlackWebhook => Ok(Check::SlackWebhook {
            name,
            url: secure_address(&one_line("url", "webhook's address")?, "webhook's address")?,
        }),
        FlowState::Teams => Ok(Check::Teams {
            name,
            url: secure_address(&one_line("url", "workflow's address")?, "workflow's address")?,
        }),
        FlowState::Matrix => {
            let token = one_line("token", "access token")?;
            if token.contains(char::is_whitespace) {
                return Err("Paste the access token without spaces.".into());
            }
            let room = one_line("room", "room")?;
            let ok = (room.starts_with('#') || room.starts_with('!'))
                && room.contains(':')
                && room.len() <= 255
                && !room.contains(char::is_whitespace);
            if !ok {
                return Err(
                    "Give the room's address (#home:matrix.org) or its id (!abc…:matrix.org).".into(),
                );
            }
            Ok(Check::Matrix {
                name,
                server: one_line("server", "homeserver")?,
                token,
                room,
            })
        }
        FlowState::Email => {
            let host = one_line("server", "mail server")?;
            if !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
            {
                return Err("Give the mail server's name, such as smtp.example.org.".into());
            }
            let security = match text(input, "security").as_str() {
                "" | "tls" => Security::Tls,
                "starttls" => Security::Starttls,
                _ => return Err("Choose tls or starttls.".into()),
            };
            let port: u16 = match text(input, "port").parse() {
                Ok(p) if p > 0 => p,
                _ => return Err("Give the port: 465 for tls, 587 for starttls.".into()),
            };
            if port == 25 {
                return Err("Port 25 is for mail between servers; use 465 (tls) or 587 (starttls).".into());
            }
            let from = one_line("from", "address messages come from")?;
            if !email::valid_address(&from) {
                return Err(format!("{from} is not an address this module can send from."));
            }
            let to: Vec<String> = text(input, "to")
                .split([',', ';', ' '])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            if to.is_empty() || to.len() > email::MAX_TO {
                return Err(format!("Give from 1 to {} addresses to send to.", email::MAX_TO));
            }
            if let Some(bad) = to.iter().find(|a| !email::valid_address(a)) {
                return Err(format!("{bad} is not an address this module can send to."));
            }
            Ok(Check::Email {
                name,
                host: host.to_ascii_lowercase(),
                port,
                security,
                user: text(input, "user"),
                password: input
                    .get("password")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                from,
                to,
            })
        }
        FlowState::WebService => {
            let raw = one_line("url", "address")?;
            let u = parse_url(&raw).map_err(|e| format!("The address cannot be read: {e}."))?;
            if raw.contains(['{', '}', '#']) {
                return Err("The address is where requests begin: rules add what comes after it.".into());
            }
            let _ = u;
            let secret_header = input
                .get("secret_header")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .map(str::to_owned);
            if secret_header
                .as_deref()
                .is_some_and(|h| webhook::parse_header(h).is_none())
            {
                return Err(
                    "Write the header as Name: value, on one line (not Host or Content-Type).".into(),
                );
            }
            Ok(Check::WebService {
                name,
                url: raw,
                secret_header,
            })
        }
        FlowState::Webhook => {
            let raw = one_line("url", "address")?;
            let u = parse_url(&raw).map_err(|e| format!("The address cannot be read: {e}."))?;
            let _ = u;
            let method = match text(input, "method").as_str() {
                "" | "post" => Method::Post,
                "get" => Method::Get,
                _ => return Err("Choose post or get.".into()),
            };
            let body = match text(input, "body").as_str() {
                "" | "json" => BodyKind::Json,
                "text" => BodyKind::Text,
                _ => return Err("Choose json or text.".into()),
            };
            if method == Method::Get && !raw.contains("{text}") {
                return Err("For a GET, put {text} in the address where the message goes.".into());
            }
            let field_ok = |f: &str| {
                f.len() <= 64
                    && f.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            };
            let text_field = match text(input, "text_field") {
                f if f.is_empty() => "text".to_owned(),
                f if field_ok(&f) => f,
                _ => return Err("A field's name has letters, digits, - and _ only.".into()),
            };
            let title_field = Some(text(input, "title_field")).filter(|f| !f.is_empty());
            if title_field
                .as_deref()
                .is_some_and(|f| !field_ok(f) || f == text_field)
            {
                return Err(
                    "The title field's name has letters, digits, - and _ only, and is not the text field's."
                        .into(),
                );
            }
            let header = Some(text(input, "header")).filter(|h| !h.is_empty());
            let secret_header = input
                .get("secret_header")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .map(str::to_owned);
            for h in [&header, &secret_header].into_iter().flatten() {
                if webhook::parse_header(h).is_none() {
                    return Err(
                        "Write a header as Name: value, on one line (not Host or Content-Type).".into(),
                    );
                }
            }
            let max_length = text(input, "max_length")
                .parse::<usize>()
                .unwrap_or(4000)
                .clamp(100, 4000);
            Ok(Check::Webhook {
                name,
                url: raw,
                method,
                body,
                text_field,
                title_field,
                header,
                secret_header,
                max_length,
            })
        }
        FlowState::Ntfy => {
            let topic = one_line("topic", "topic")?;
            let reply_topic = one_line("reply_topic", "reply topic")?;
            if !ntfy::valid_topic(&topic) || !ntfy::valid_topic(&reply_topic) {
                return Err("A topic's name has up to 64 letters, digits, - and _.".into());
            }
            if topic == reply_topic {
                return Err("The reply topic is another topic than the one messages go to.".into());
            }
            let token = input
                .get("access_token")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
                .to_owned();
            let user = text(input, "user");
            let password = input
                .get("password")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if !token.is_empty() && !user.is_empty() {
                return Err("Give an access token, or a user name and password, not both.".into());
            }
            if !token.is_empty() && (!token.starts_with("tk_") || token.contains(char::is_whitespace)) {
                return Err("An access token begins with tk_.".into());
            }
            if user.contains(':') || user.chars().any(char::is_control) {
                return Err("A user name has no colon in it.".into());
            }
            if user.is_empty() && !password.is_empty() {
                return Err("Give the user name that goes with the password.".into());
            }
            let server = match text(input, "server") {
                s if s.is_empty() => ntfy::SERVER.to_owned(),
                s => s.trim_end_matches('/').to_owned(),
            };
            // A login goes only over HTTPS, or to this machine.
            let server = if !token.is_empty() || !user.is_empty() {
                secure_address(&server, "server's address")?
            } else {
                parse_url(&server).map_err(|e| format!("The server's address cannot be read: {e}."))?;
                server
            };
            if parse_url(&server).is_ok_and(|u| u.target != "/") {
                return Err(
                    "Give the server's address alone, such as https://ntfy.sh, without a topic.".into(),
                );
            }
            let tags: Vec<String> = text(input, "tags")
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned)
                .collect();
            if tags.len() > ntfy::MAX_TAGS || !tags.iter().all(|t| ntfy::valid_tag(t)) {
                return Err(format!(
                    "Give up to {} tags, separated by commas: letters, digits, -, _ and +.",
                    ntfy::MAX_TAGS
                ));
            }
            Ok(Check::Ntfy {
                name,
                server,
                topic,
                reply_topic,
                token,
                user,
                password,
                tags,
            })
        }
        FlowState::Pushover => {
            let token = one_line("app_token", "application's API token")?;
            if !pushover::valid_key(&token) {
                return Err("The API token has 30 letters and digits: copy it from the application's page at pushover.net.".into());
            }
            let user_key = one_line("user_key", "user key")?;
            if !pushover::valid_key(&user_key) {
                return Err("The user key has 30 letters and digits: copy it from pushover.net once you are logged in.".into());
            }
            let device = pushover::devices(&text(input, "device")).ok_or_else(|| {
                format!(
                    "Name up to {} devices, separated by commas: letters, digits, - and _, at most 25 each.",
                    pushover::MAX_DEVICES
                )
            })?;
            let emergency = match text(input, "important").as_str() {
                "" | "high" => false,
                "emergency" => true,
                _ => return Err("Choose high or emergency.".into()),
            };
            Ok(Check::Pushover {
                name,
                token,
                user_key,
                device,
                emergency,
            })
        }
        _ => {
            let _ = store;
            Err("This step takes no form.".into())
        }
    }
}

fn welcome() -> Message {
    Message {
        title: None,
        text: WELCOME.into(),
        importance: Importance::Normal,
        buttons: Vec::new(),
        reference: String::new(),
        picture: None,
    }
}

fn failed(title: &str, text: impl Into<String>) -> SetupOutcome {
    SetupOutcome::Failed {
        title: title.into(),
        text: text.into(),
    }
}

pub fn host_of(url: &str) -> String {
    parse_url(url).map(|u| u.host).unwrap_or_default()
}

fn ready(service: Service, secrets: Secrets, name: String, done: String) -> SetupOutcome {
    SetupOutcome::Ready(Box::new(NewChannel {
        service,
        secrets,
        name,
        done,
    }))
}

impl Check {
    pub fn title(&self) -> String {
        match self {
            Check::Telegram { .. } => "Asking Telegram".into(),
            Check::SlackBot { .. } | Check::SlackWebhook { .. } => "Asking Slack".into(),
            Check::Teams { .. } => "Sending to Teams".into(),
            Check::Matrix { .. } => "Asking the homeserver".into(),
            Check::Email { host, .. } => format!("Asking {host}"),
            Check::Webhook { .. } => "Sending to the address".into(),
            Check::WebService { .. } => "Keeping the web service".into(),
            Check::Ntfy { .. } => "Publishing to the topic".into(),
            Check::Pushover { .. } => "Asking Pushover".into(),
        }
    }

    pub async fn run(self, client: &Client, urls: &Urls) -> SetupOutcome {
        let sent = |r: Result<crate::net::Sent, SendError>, title: &str| {
            r.map(|_| ()).map_err(|e| failed(title, format!("{}.", e.why())))
        };
        match self {
            Check::Telegram { name, api, token } => match telegram::get_me(client, &api, &token).await {
                Ok(bot) => SetupOutcome::TelegramBot {
                    name,
                    api,
                    token: Secret(token),
                    bot,
                },
                Err(e) => failed("Telegram refused the bot", e),
            },
            Check::SlackBot {
                name,
                token,
                app_token,
                channel,
            } => {
                let team = match slack::auth_test(client, &urls.slack, &token).await {
                    Ok(t) => t,
                    Err(e) => return failed("Slack refused the bot", e),
                };
                if let Err(e) = slack::check_app_token(client, &urls.slack, &app_token).await {
                    return failed("Slack refused Socket Mode", e);
                }
                let id = match slack::post(client, &urls.slack, &token, &channel, &welcome()).await {
                    Ok((_, id)) => id,
                    Err(e) => return failed("The first message did not go", format!("{}.", e.why())),
                };
                let done =
                    format!("Messages go to {channel} in {team}, with their buttons; presses come back.");
                ready(
                    Service::Slack {
                        channel: id,
                        channel_name: channel,
                        team,
                        webhook: false,
                    },
                    Secrets {
                        token: Secret(token),
                        app_token: Secret(app_token),
                        ..Default::default()
                    },
                    name,
                    done,
                )
            }
            Check::SlackWebhook { name, url } => {
                if let Err(e) = sent(
                    slack::post_webhook(client, &url, &welcome()).await,
                    "The first message did not go",
                ) {
                    return e;
                }
                ready(
                    Service::Slack {
                        channel: String::new(),
                        channel_name: String::new(),
                        team: String::new(),
                        webhook: true,
                    },
                    Secrets {
                        url: Secret(url),
                        ..Default::default()
                    },
                    name,
                    "Messages go to the webhook's channel, with their buttons written out.".into(),
                )
            }
            Check::Teams { name, url } => {
                if let Err(e) = sent(
                    teams::send(client, &url, &welcome()).await,
                    "Teams did not take the first message",
                ) {
                    return e;
                }
                let host = host_of(&url);
                ready(
                    Service::Teams { host },
                    Secrets {
                        url: Secret(url),
                        ..Default::default()
                    },
                    name,
                    "Messages go to the Teams channel as cards, with their buttons written out.".into(),
                )
            }
            Check::Matrix {
                name,
                server,
                token,
                room,
            } => {
                let base = match matrix::discover(client, &server).await {
                    Ok(b) => b,
                    Err(e) => return failed("The homeserver cannot be used", e),
                };
                let user = match matrix::whoami(client, &base, &token).await {
                    Ok(u) => u,
                    Err(e) => return failed("The homeserver refused", e),
                };
                let id = match matrix::join(client, &base, &token, &room).await {
                    Ok(id) => id,
                    Err(e) => return failed("The room cannot be joined", e),
                };
                match matrix::encrypted(client, &base, &token, &id).await {
                    Ok(false) => {}
                    Ok(true) => {
                        return failed(
                            "The room is encrypted",
                            "This room uses end-to-end encryption, and HomeSM does not encrypt its messages: it could not send to the room, and could not read the answers. Make a room for HomeSM without encryption (in Element, turn off \"Enable end-to-end encryption\" when creating it; it cannot be turned off later), invite the account, and try again.",
                        );
                    }
                    Err(e) => return failed("The room cannot be read", e),
                }
                let room_name = matrix::room_name(client, &base, &token, &id)
                    .await
                    .unwrap_or(room);
                if let Err(e) = sent(
                    matrix::send(client, &base, &token, &id, &welcome(), None).await,
                    "The first message did not go",
                ) {
                    return e;
                }
                let done =
                    format!("Messages go to {room_name}; a reply with a button's number or words answers.");
                ready(
                    Service::Matrix {
                        homeserver: base,
                        room: id,
                        room_name,
                        user,
                    },
                    Secrets {
                        token: Secret(token),
                        ..Default::default()
                    },
                    name,
                    done,
                )
            }
            Check::Email {
                name,
                host,
                port,
                security,
                user,
                password,
                from,
                to,
            } => {
                let a = email::Account {
                    host: &host,
                    port,
                    security,
                    user: &user,
                    password: &password,
                    from: &from,
                    to: &to,
                };
                if let Err(e) = sent(
                    email::send(client, &a, &welcome(), None).await,
                    "The first message did not go",
                ) {
                    return e;
                }
                let done = format!("Messages go to {}; the first one is on its way.", to.join(", "));
                ready(
                    Service::Email {
                        host,
                        port,
                        security,
                        user,
                        from,
                        to,
                    },
                    Secrets {
                        password: Secret(password),
                        ..Default::default()
                    },
                    name,
                    done,
                )
            }
            // Nothing is sent: a service's own address may answer nothing
            // useful, and a request is a rule's to make.
            Check::WebService {
                name,
                url,
                secret_header,
            } => {
                let host = host_of(&url);
                ready(
                    Service::Api { host: host.clone() },
                    Secrets {
                        url: Secret(url),
                        header: Secret(secret_header.unwrap_or_default()),
                        ..Default::default()
                    },
                    name,
                    format!("Rules can send requests to {host} with the step \"Send a web request\"."),
                )
            }
            Check::Webhook {
                name,
                url,
                method,
                body,
                text_field,
                title_field,
                header,
                secret_header,
                max_length,
            } => {
                let t = webhook::Target {
                    url: &url,
                    method,
                    body,
                    text_field: &text_field,
                    title_field: title_field.as_deref(),
                    header: header.as_deref(),
                    secret_header: secret_header.as_deref(),
                    max_length,
                };
                if let Err(e) = sent(
                    webhook::send(client, &t, &welcome()).await,
                    "The first message did not go",
                ) {
                    return e;
                }
                let host = host_of(&url);
                ready(
                    Service::Webhook {
                        method,
                        body,
                        text_field,
                        title_field,
                        header,
                        max_length,
                        host: host.clone(),
                    },
                    Secrets {
                        url: Secret(url),
                        header: Secret(secret_header.unwrap_or_default()),
                        ..Default::default()
                    },
                    name,
                    format!("Messages go to {host} as a web request."),
                )
            }
            Check::Ntfy {
                name,
                server,
                topic,
                reply_topic,
                token,
                user,
                password,
                tags,
            } => {
                let auth = ntfy::auth(&token, &user, &password);
                let t = ntfy::Target {
                    server: &server,
                    topic: &topic,
                    reply: None,
                    auth: auth.as_deref(),
                    tags: &tags,
                };
                if let Err(e) = sent(
                    ntfy::send(client, &t, &welcome(), None).await,
                    "ntfy did not take the first message",
                ) {
                    return e;
                }
                // Without a login the reply topic is as open as the topic.
                // With one, the app's answers come without it: the reply
                // topic must take them, and the login must read it.
                let why_not = if auth.is_none() {
                    None
                } else if let Err(e) = ntfy::publish_plain(
                    client,
                    &server,
                    &reply_topic,
                    "HomeSM checks that answers come back here.",
                )
                .await
                {
                    Some(format!(
                        "the reply topic does not take an answer without a login ({e}); allow everyone to write to it on the server (ntfy access everyone <reply topic> write-only)"
                    ))
                } else if let Err(e) = ntfy::can_read(client, &server, &reply_topic, auth.as_deref()).await {
                    Some(format!("the login may not read the reply topic ({e})"))
                } else {
                    None
                };
                let host = host_of(&server);
                let done = match &why_not {
                    None => format!(
                        "Messages go to the topic on {host}, with their buttons; answers come back through the reply topic."
                    ),
                    Some(w) => format!(
                        "Messages go to the topic on {host}, with their buttons written out: {w}. Then remove this channel and add it again to have the buttons answered."
                    ),
                };
                ready(
                    Service::Ntfy {
                        server,
                        user,
                        tags,
                        answers: why_not.is_none(),
                    },
                    Secrets {
                        token: Secret(token),
                        password: Secret(password),
                        topic: Secret(topic),
                        reply_topic: Secret(reply_topic),
                        ..Default::default()
                    },
                    name,
                    done,
                )
            }
            Check::Pushover {
                name,
                token,
                user_key,
                device,
                emergency,
            } => {
                let known = match pushover::validate(client, &urls.pushover, &token, &user_key, &device).await
                {
                    Ok(d) => d,
                    Err(e) => return failed("Pushover refused", format!("{e}.")),
                };
                let t = pushover::Target {
                    api: &urls.pushover,
                    token: &token,
                    user: &user_key,
                    device: &device,
                    emergency,
                };
                if let Err(e) = sent(
                    pushover::send(client, &t, &welcome(), None).await,
                    "The first message did not go",
                ) {
                    return e;
                }
                let to = match (device.is_empty(), known.is_empty()) {
                    (false, _) => device.replace(',', ", "),
                    (true, false) => format!("all your devices ({})", known.join(", ")),
                    (true, true) => "all your devices".to_owned(),
                };
                let important = if emergency {
                    "important ones are repeated until someone acknowledges them, and the acknowledgement answers"
                } else {
                    "important ones go with high priority"
                };
                ready(
                    Service::Pushover { device, emergency },
                    Secrets {
                        token: Secret(token),
                        user_key: Secret(user_key),
                        ..Default::default()
                    },
                    name,
                    format!("Messages go to {to}, with their buttons written out; {important}."),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn input(pairs: &[(&str, Value)]) -> Map<String, Value> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()
    }

    #[test]
    fn every_form_draws_and_reads() {
        let store = Store::default();
        for s in [
            FlowState::Telegram,
            FlowState::SlackBot,
            FlowState::SlackWebhook,
            FlowState::Teams,
            FlowState::Matrix,
            FlowState::Email,
            FlowState::Webhook,
            FlowState::WebService,
            FlowState::Ntfy,
            FlowState::Pushover,
        ] {
            let st = step(&s, None, &Map::new());
            let form = st.form.unwrap();
            let order: Vec<&str> = form["order"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .collect();
            for k in &order {
                assert!(form["properties"][*k].is_object(), "{s:?}: {k}");
            }
            for (k, p) in form["properties"].as_object().unwrap() {
                if p["format"] == "password" {
                    assert!(
                        p.get("default").is_none(),
                        "{s:?}: a secret {k} is never given back"
                    );
                }
            }
            assert!(read(&s, &input(&[("name", json!(""))]), &store).is_err());
        }
        assert!(
            step(&FlowState::SlackChoose, None, &Map::new())
                .choices
                .unwrap()
                .len()
                == 2
        );
        let ok = read(
            &FlowState::Telegram,
            &input(&[
                ("name", json!("Family")),
                ("token", json!("123456:ABCDEFGHIJKLMNOPQRSTUVWXYZ_-12")),
            ]),
            &store,
        );
        assert!(matches!(ok, Ok(Check::Telegram { ref api, .. }) if api == telegram::API));
        let bad = read(
            &FlowState::Telegram,
            &input(&[
                ("name", json!("Family")),
                ("token", json!("123456:AB")),
                ("api", json!("http://example.org")),
            ]),
            &store,
        );
        assert!(bad.is_err());
        let plain = read(
            &FlowState::Telegram,
            &input(&[
                ("name", json!("F")),
                ("token", json!("123456:ABCDEFGHIJKLMNOPQRSTUVWXYZ")),
                ("api", json!("http://bot.example.org")),
            ]),
            &store,
        );
        assert!(
            plain.is_err(),
            "a token never goes over plain HTTP to another machine"
        );
        let mail = read(
            &FlowState::Email,
            &input(&[
                ("name", json!("Email")),
                ("server", json!("smtp.example.org")),
                ("security", json!("starttls")),
                ("port", json!(587)),
                ("from", json!("home@example.org")),
                ("to", json!("amy@example.org, bo@example.org")),
            ]),
            &store,
        );
        assert!(
            matches!(mail, Ok(Check::Email { ref to, security: Security::Starttls, port: 587, .. }) if to.len() == 2)
        );
        let get = read(
            &FlowState::Webhook,
            &input(&[
                ("name", json!("W")),
                ("url", json!("https://x.example/a")),
                ("method", json!("get")),
            ]),
            &store,
        );
        assert!(get.is_err(), "a GET needs {{text}} in its address");
    }

    #[test]
    fn ntfy_and_pushover_forms() {
        let store = Store::default();
        // Each drawing offers new long random topics, and a code to open one.
        let a = step(&FlowState::Ntfy, None, &Map::new());
        let b = step(&FlowState::Ntfy, None, &Map::new());
        let topic = |s: &Step, k: &str| {
            s.form.as_ref().unwrap()["properties"][k]["default"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        assert_ne!(topic(&a, "topic"), topic(&b, "topic"));
        assert_ne!(topic(&a, "topic"), topic(&a, "reply_topic"));
        assert!(topic(&a, "topic").len() >= 31);
        let qr = a.qr.as_ref().unwrap();
        assert_eq!(qr.text, format!("https://ntfy.sh/{}", topic(&a, "topic")));
        let required = &a.form.as_ref().unwrap()["required"];
        assert_eq!(required, &json!(["name", "server", "topic", "reply_topic"]));

        let form = |extra: &[(&str, Value)]| {
            let mut i = input(&[
                ("name", json!("Phones")),
                ("server", json!("https://ntfy.example.org/")),
                ("topic", json!("homesm_aaaa")),
                ("reply_topic", json!("homesm_bbbb")),
            ]);
            for (k, v) in extra {
                i.insert((*k).to_owned(), v.clone());
            }
            read(&FlowState::Ntfy, &i, &store)
        };
        let ok = form(&[("tags", json!("house, +1"))]);
        assert!(
            matches!(ok, Ok(Check::Ntfy { ref server, ref tags, .. }) if server == "https://ntfy.example.org" && tags.len() == 2)
        );
        assert!(
            form(&[("reply_topic", json!("homesm_aaaa"))]).is_err(),
            "two topics"
        );
        assert!(form(&[("topic", json!("a b"))]).is_err());
        assert!(
            form(&[("access_token", json!("tk_x")), ("user", json!("amy"))]).is_err(),
            "one login"
        );
        assert!(
            form(&[("access_token", json!("abc"))]).is_err(),
            "a token begins with tk_"
        );
        assert!(form(&[("tags", json!("a,b,c,d,e,f"))]).is_err());
        assert!(
            form(&[("server", json!("https://ntfy.sh/mytopic"))]).is_err(),
            "the server alone"
        );
        // A login never goes over plain HTTP to another machine; without one, a server at home may be HTTP.
        assert!(
            form(&[
                ("server", json!("http://192.168.1.5")),
                ("access_token", json!("tk_abc"))
            ])
            .is_err()
        );
        assert!(form(&[("server", json!("http://192.168.1.5"))]).is_ok());

        let key = "azGDORePK8gMaC0QOYAMyEEuzJnyUi";
        let po = |extra: &[(&str, Value)]| {
            let mut i = input(&[
                ("name", json!("Phones")),
                ("app_token", json!(key)),
                ("user_key", json!(key)),
            ]);
            for (k, v) in extra {
                i.insert((*k).to_owned(), v.clone());
            }
            read(&FlowState::Pushover, &i, &store)
        };
        assert!(
            matches!(po(&[]), Ok(Check::Pushover { emergency: false, ref device, .. }) if device.is_empty())
        );
        assert!(matches!(
            po(&[("important", json!("emergency")), ("device", json!("pixel7, ipad"))]),
            Ok(Check::Pushover { emergency: true, ref device, .. }) if device == "pixel7,ipad"
        ));
        assert!(po(&[("app_token", json!("short"))]).is_err());
        assert!(po(&[("device", json!("my phone"))]).is_err());
        assert!(po(&[("important", json!("loud"))]).is_err());
    }
}
