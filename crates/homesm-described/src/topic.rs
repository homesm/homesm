//! MQTT topics a person adds with "Add an MQTT topic" (the flow `topic`):
//! no description to choose, only a topic to listen to (`+` and `#`
//! allowed), a topic to publish to, and whether what is published is
//! retained. Each is a device of the kind `message_topic` with the
//! capability of the same name: the last message as text and as a number,
//! the event `received` with the text and the topic it came on, and the
//! command `publish` (`docs/modules/described.md`, "MQTT topics").
//!
//! The model of such a device is built in and kept apart from the
//! descriptions a person sees. Its devices are kept in `devices.json` like
//! any, under the description [`DESCRIPTION`], which no description file
//! can have; their settings are `listen`, `publish` and `retain`.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use homesm_base::Data;
use homesm_protocol::Step;
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::desc::{self, Description, Model};
use crate::device::{Ack, Ctx, DeviceMsg, Instance, Settings};
use crate::limits;
use crate::mqtt::BrokerHandle;

/// The description a topic is kept under in `devices.json`: not of the
/// form `<maker>.<model>`, so that no description file can claim it.
pub const DESCRIPTION: &str = "mqtt-topic";
pub const CAPABILITY: &str = "message_topic";
const PART: &str = "main";

/// The model, as a description. Its bindings name the values, the command
/// and the event; [`TopicDriver`] reads and sends them itself.
const MODEL: &str = r#"
format: 1
id: mqtt.topic
maker: MQTT
model: Topic
protocol: mqtt
kind: message_topic
settings:
  listen: {type: string, title: Topic to listen to}
  publish: {type: string, title: Topic to publish to, default: ""}
  retain: {type: boolean, title: Retain what is published, default: false}
connection:
  mqtt: {base_topic: "{listen}"}
parts:
  - id: main
    capabilities:
      - capability: message_topic
        features: [publish]
        limits:
          text: {max: 1000}
        values:
          text: {mqtt: {topic: "/{listen}"}}
          number: {mqtt: {topic: "/{listen}"}}
          dropped: {mqtt: {topic: "/{listen}"}}
        commands:
          publish: {mqtt: {topic: "/{publish}", payload: {$arg: text}}}
        events:
          received: {mqtt: {topic: "/{listen}"}}
"#;

struct Models {
    publish: Arc<Model>,
    listen_only: Arc<Model>,
}

static MODELS: OnceLock<Result<Models, String>> = OnceLock::new();

fn build(publish: bool) -> Result<Model, String> {
    let mut d: Description = serde_saphyr::from_str(MODEL).map_err(|e| e.to_string())?;
    if !publish {
        for c in d.parts.iter_mut().flat_map(|p| p.capabilities.iter_mut()) {
            c.features.clear();
            c.commands.clear();
        }
    }
    let mut m = desc::compile(d, "built in").map_err(|e| e.join("; "))?;
    m.desc.id = DESCRIPTION.to_owned();
    Ok(m)
}

/// The model of a topic added with these settings: with the feature
/// `publish` and its command when it has a topic to publish to.
pub fn model_for(settings: &Settings) -> Result<Arc<Model>, String> {
    let models = MODELS.get_or_init(|| {
        Ok(Models {
            publish: Arc::new(build(true)?),
            listen_only: Arc::new(build(false)?),
        })
    });
    match models {
        Ok(m) if Topics::of(settings).publish.is_some() => Ok(m.publish.clone()),
        Ok(m) => Ok(m.listen_only.clone()),
        Err(e) => Err(format!("the model of MQTT topics does not compile: {e}")),
    }
}

/// What a topic was added with.
#[derive(Debug, Clone, PartialEq)]
pub struct Topics {
    pub listen: String,
    /// What `publish` sends to: the one entered, else the topic listened
    /// to when it has no wildcards, else none.
    pub publish: Option<String>,
    pub retain: bool,
}

impl Topics {
    pub fn of(settings: &Settings) -> Topics {
        let text = |k: &str| {
            settings
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let listen = text("listen");
        let publish = Some(text("publish"))
            .filter(|p| !p.is_empty())
            .or_else(|| (!has_wildcards(&listen)).then(|| listen.clone()));
        Topics {
            listen,
            publish,
            retain: settings.get("retain").and_then(Value::as_bool).unwrap_or(false),
        }
    }
}

// ---------------------------------------------------------------- topics

/// Whether a topic holds MQTT's wildcards (`+`, `#`).
pub fn has_wildcards(t: &str) -> bool {
    t.contains(['+', '#'])
}

/// Whether `topic` is one that `filter` stands for (MQTT 3.1.1, 4.7): `+`
/// is any one level, `#` its own level and every level below it; a topic
/// that starts with `$` is matched only by a filter that starts the same
/// way.
pub fn matches(filter: &str, topic: &str) -> bool {
    if filter == topic {
        return true;
    }
    if !has_wildcards(filter) || (topic.starts_with('$') && filter.starts_with(['+', '#'])) {
        return false;
    }
    let mut f = filter.split('/');
    let mut t = topic.split('/');
    loop {
        match (f.next(), t.next()) {
            (Some("#"), _) => return true,
            (Some("+"), Some(_)) => {}
            (Some(a), Some(b)) if a == b => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

fn length_problem(t: &str) -> Option<String> {
    if t.chars().count() > limits::TOPIC_LENGTH {
        return Some(format!("is longer than {} characters", limits::TOPIC_LENGTH));
    }
    if t.chars().any(char::is_control) {
        return Some("holds a control character".into());
    }
    None
}

/// Why `t` cannot be listened to, if it cannot: MQTT's rules for a filter
/// (`+` alone in its level, `#` alone in the last one), the length, and
/// the first level written out, so that one topic never asks the broker
/// for every message it passes.
pub fn listen_problem(t: &str) -> Option<String> {
    if t.is_empty() {
        return Some("is needed".into());
    }
    if let Some(p) = length_problem(t) {
        return Some(p);
    }
    let levels: Vec<&str> = t.split('/').collect();
    for (i, level) in levels.iter().enumerate() {
        if has_wildcards(level) && *level != "+" && *level != "#" {
            return Some(
                "has + or # beside other characters: each stands alone between slashes, as in home/+/state"
                    .into(),
            );
        }
        if *level == "#" && i + 1 < levels.len() {
            return Some("has # before its end: # comes last, as in home/#".into());
        }
    }
    if levels.first().is_some_and(|l| has_wildcards(l)) {
        return Some("starts with + or #: its first level is written out, as in home/+".into());
    }
    None
}

/// Why `t` cannot be published to, if it cannot.
pub fn publish_problem(t: &str) -> Option<String> {
    if has_wildcards(t) {
        return Some("holds + or #: a message is published to one topic".into());
    }
    length_problem(t)
}

// ---------------------------------------------------------------- messages

/// A message as the device's text: read as UTF-8 (a byte that is not is
/// shown as �), the spaces and line ends around it taken off, and cut to
/// `limits::TOPIC_TEXT` characters ending with "…". True when it was cut.
pub fn text_of(payload: &[u8]) -> (String, bool) {
    let s = String::from_utf8_lossy(payload);
    let t = s.trim();
    match t.char_indices().nth(limits::TOPIC_TEXT) {
        None => (t.to_owned(), false),
        Some(_) => {
            let end = t.char_indices().nth(limits::TOPIC_TEXT - 1).map_or(0, |(i, _)| i);
            (format!("{}…", &t[..end]), true)
        }
    }
}

/// A text as a number, when it is one as JSON writes numbers (`21.5`,
/// `-3`, `1e3`).
pub fn number_of(text: &str) -> Option<f64> {
    if !text.starts_with(|c: char| c == '-' || c.is_ascii_digit()) {
        return None;
    }
    serde_json::from_str::<f64>(text).ok().filter(|n| n.is_finite())
}

/// The text `publish` leads to when the device hears its own message back:
/// when the topic it publishes to is one it listens to.
pub fn echo(inst: &Instance, args: &BTreeMap<String, Data>) -> Option<String> {
    let t = Topics::of(&inst.settings);
    let to = t.publish?;
    if !matches(&t.listen, &to) {
        return None;
    }
    match args.get("text") {
        Some(Data::Text(s)) => Some(text_of(s.as_bytes()).0),
        _ => None,
    }
}

/// Messages a topic takes: `limits::TOPIC_RATE` a second, up to
/// `limits::TOPIC_BURST` at once after a quiet spell.
#[derive(Debug)]
pub struct Bucket {
    tokens: f64,
    at: Instant,
}

impl Bucket {
    pub fn new(now: Instant) -> Bucket {
        Bucket {
            tokens: limits::TOPIC_BURST,
            at: now,
        }
    }

    /// Takes a message at `now`, if one may be taken.
    pub fn take(&mut self, now: Instant) -> bool {
        let refill = now.saturating_duration_since(self.at).as_secs_f64() * limits::TOPIC_RATE;
        self.tokens = (self.tokens + refill).min(limits::TOPIC_BURST);
        self.at = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

// ---------------------------------------------------------------- set-up

pub fn form_step(entered: &Settings) -> Step {
    let mut props = json!({
        "listen": {
            "type": "string", "title": "Topic to listen to", "maxLength": limits::TOPIC_LENGTH,
            "description": "Its messages become the device's last message, and a number when they are one, \
                            and the event Message received for rules. + stands for any one level and # for every \
                            level below, as in home/+/state or zigbee2mqtt/#; the first level is written out."
        },
        "publish": {
            "type": "string", "title": "Topic to publish to", "maxLength": limits::TOPIC_LENGTH,
            "description": "Where Publish sends a message. Leave it empty to publish to the topic listened to; \
                            a topic with + or # needs one written out here, or the device only listens."
        },
        "retain": {
            "type": "boolean", "title": "Retain what is published", "default": false,
            "description": "The broker keeps the last message published and hands it to everyone who starts \
                            listening later."
        },
    });
    for k in ["listen", "publish", "retain"] {
        if let Some(v) = entered.get(k) {
            props[k]["default"] = v.clone();
        }
    }
    Step::form(
        "Add an MQTT topic",
        Some(
            "HomeSM listens to a topic on the MQTT broker and can publish to it. The topic becomes a device, \
             with a name and a room like any other, for screens and rules."
                .into(),
        ),
        json!({"type": "object", "required": ["listen"], "properties": props}),
    )
}

/// What was entered, as a topic's settings (the topics trimmed), and every
/// problem with it.
pub fn settings_from(input: &Map<String, Value>) -> (Settings, Vec<String>) {
    let text = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or_default().trim();
    let listen = text("listen");
    let publish = text("publish");
    let retain = input.get("retain").and_then(Value::as_bool).unwrap_or(false);
    let mut problems = Vec::new();
    if let Some(p) = listen_problem(listen) {
        problems.push(format!("The topic to listen to {p}"));
    }
    if !publish.is_empty()
        && let Some(p) = publish_problem(publish)
    {
        problems.push(format!("The topic to publish to {p}"));
    }
    let mut s = Settings::new();
    s.insert("listen".into(), listen.into());
    if !publish.is_empty() {
        s.insert("publish".into(), publish.into());
    }
    s.insert("retain".into(), retain.into());
    (s, problems)
}

pub fn done_step(settings: &Settings) -> Step {
    let t = Topics::of(settings);
    let publish = match &t.publish {
        Some(p) if *p == t.listen => " Publish sends to the same topic.".to_string(),
        Some(p) => format!(" Publish sends to {p}."),
        None => " It only listens: a topic with + or # has no topic to publish to.".to_string(),
    };
    Step::done(
        "Topic added",
        Some(format!(
            "{} is added.{publish} It is listed with the other devices, where it can be given a name and a room.",
            t.listen
        )),
    )
}

/// The name a new topic device gets: its topic, at most 60 characters.
pub fn suggested_name(settings: &Settings) -> String {
    let t = Topics::of(settings).listen;
    match t.char_indices().nth(60) {
        None => t,
        Some(_) => {
            let end = t.char_indices().nth(59).map_or(0, |(i, _)| i);
            format!("{}…", &t[..end])
        }
    }
}

// ---------------------------------------------------------------- driver

/// A message whose values wait for the end of the second (`Values`).
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub text: String,
    pub number: Option<f64>,
    /// When it arrived, in milliseconds since 1970.
    pub at: i64,
}

/// When a topic's values are reported: the first message after a quiet
/// second at once, then at most once every `limits::TOPIC_VALUES_EVERY`,
/// the latest message of that stretch when it ends.
#[derive(Debug, Default)]
pub struct Values {
    held: Option<Message>,
    until: Option<Instant>,
}

impl Values {
    /// A message arrived at `now`: the one to report now, if any.
    pub fn arrived(&mut self, m: Message, now: Instant) -> Option<Message> {
        if self.until.is_some_and(|t| now < t) {
            self.held = Some(m);
            return None;
        }
        self.held = None;
        self.until = Some(now + limits::TOPIC_VALUES_EVERY);
        Some(m)
    }

    /// When the stretch ends, while one runs.
    pub fn due(&self) -> Option<Instant> {
        self.until
    }

    /// The stretch ended at `now`: the latest message held in it, which
    /// starts the next stretch, or none, which ends them.
    pub fn ended(&mut self, now: Instant) -> Option<Message> {
        if self.until.is_none_or(|t| now < t) {
            return None;
        }
        let m = self.held.take();
        self.until = m.is_some().then(|| now + limits::TOPIC_VALUES_EVERY);
        m
    }

    /// The broker connection went: nothing waits any more.
    pub fn clear(&mut self) {
        *self = Values::default();
    }
}

/// An MQTT topic at run time. The broker task passes its messages on at
/// its rate and counts what it drops; the count comes through a watch, so
/// that it arrives while the inbox is full, and is reported at most once
/// every `limits::TOPIC_DROP_REPORT`. Its values go out at most once a
/// second (`Values`); each message is an event at once.
pub struct TopicDriver {
    broker: Option<BrokerHandle>,
    inbox: mpsc::Sender<DeviceMsg>,
    topics: Topics,
    /// The values' indices in the model.
    text: usize,
    number: Option<usize>,
    dropped_value: Option<usize>,
    /// Messages dropped since the device started, and when to report them.
    dropped: u64,
    tell: Option<watch::Sender<u64>>,
    count: watch::Receiver<u64>,
    counting: bool,
    report_at: Option<Instant>,
    /// When dropping was last logged.
    warned_at: Option<Instant>,
    /// Whether the last message reported was a number.
    was_number: bool,
    values: Values,
}

impl TopicDriver {
    pub fn new(
        inst: &Instance,
        broker: Option<BrokerHandle>,
        inbox: mpsc::Sender<DeviceMsg>,
    ) -> Result<TopicDriver, String> {
        let topics = Topics::of(&inst.settings);
        if let Some(p) = listen_problem(&topics.listen) {
            return Err(format!("the topic {} {p}", topics.listen));
        }
        let index = |v: &str| {
            inst.model
                .values
                .iter()
                .position(|b| b.part == PART && b.capability == CAPABILITY && b.value == v)
        };
        let (tell, count) = watch::channel(0);
        Ok(TopicDriver {
            broker,
            inbox,
            text: index("text").ok_or("the model of MQTT topics has no text")?,
            number: index("number"),
            dropped_value: index("dropped"),
            topics,
            dropped: 0,
            tell: Some(tell),
            count,
            counting: true,
            report_at: None,
            warned_at: None,
            was_number: false,
            values: Values::default(),
        })
    }

    pub fn start(&mut self, ctx: &mut Ctx) {
        match (&self.broker, self.tell.take()) {
            (Some(b), Some(tell)) => {
                b.register_topic(ctx.id(), self.topics.listen.clone(), self.inbox.clone(), tell)
            }
            _ => ctx.set_online(false),
        }
    }

    /// The count of dropped messages, when it changes.
    pub async fn dropped_changed(&mut self) -> u64 {
        if self.counting {
            if self.count.changed().await.is_ok() {
                return *self.count.borrow_and_update();
            }
            // The broker task let the topic go.
            self.counting = false;
        }
        std::future::pending().await
    }

    pub fn on_dropped(&mut self, ctx: &mut Ctx, dropped: u64) {
        self.dropped = dropped;
        let now = Instant::now();
        if self.report_at.is_none() {
            self.report_at = Some(now + limits::TOPIC_DROP_REPORT);
        }
        if self
            .warned_at
            .is_none_or(|t| now.duration_since(t) >= limits::TOPIC_DROP_WARN)
        {
            self.warned_at = Some(now);
            tracing::warn!(
                "{}: messages on {} come faster than {} a second; the ones over it are dropped ({dropped} so far)",
                ctx.id(),
                self.topics.listen,
                limits::TOPIC_RATE
            );
        }
    }

    /// A topic is there while the broker connection is.
    pub fn on_broker(&mut self, ctx: &mut Ctx, up: bool) {
        if !up {
            self.values.clear();
        }
        ctx.set_online(up);
        if up {
            self.report_dropped(ctx);
        }
    }

    pub fn next_due(&self) -> Option<Instant> {
        match (self.report_at, self.values.due()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    pub fn due(&mut self, ctx: &mut Ctx, now: Instant) {
        if self.report_at.is_some_and(|t| t <= now) {
            self.report_at = None;
            self.report_dropped(ctx);
        }
        if let Some(m) = self.values.ended(now) {
            self.report_values(ctx, m);
        }
    }

    fn report_values(&mut self, ctx: &mut Ctx, m: Message) {
        ctx.report_from(self.text, Data::Text(m.text), m.at);
        if let Some(i) = self.number {
            match m.number {
                Some(n) => {
                    ctx.report_from(i, Data::Number(n), m.at);
                    self.was_number = true;
                }
                None if self.was_number => {
                    ctx.report_from(i, Data::Null, m.at);
                    self.was_number = false;
                }
                None => {}
            }
        }
    }

    fn report_dropped(&self, ctx: &mut Ctx) {
        if let Some(i) = self.dropped_value {
            ctx.report(i, Data::Number(self.dropped as f64));
        }
    }

    pub fn on_message(&mut self, ctx: &mut Ctx, topic: &str, payload: &Bytes, retained: bool) {
        let (text, cut) = text_of(payload);
        let number = if cut { None } else { number_of(&text) };
        let data = Data::Text(text.clone());
        // HomeSM's own message, back from the broker: it confirms `publish`
        // at once, even while its values wait, and is no event.
        let echo = ctx.expects(self.text, &data);
        if echo {
            ctx.confirm(self.text, &data);
        }
        let m = Message {
            text: text.clone(),
            number,
            at: homesm_base::time::now_ms(),
        };
        if let Some(m) = self.values.arrived(m, Instant::now()) {
            self.report_values(ctx, m);
        }
        // A retained message is what the broker kept, not something that
        // happened now.
        if !retained && !echo {
            let data = BTreeMap::from([
                ("text".to_owned(), Data::Text(text)),
                ("topic".to_owned(), Data::Text(topic.to_owned())),
            ]);
            ctx.notifier
                .event(ctx.id(), PART, CAPABILITY, "received", Some(data));
        }
    }

    pub async fn send(&mut self, args: &BTreeMap<String, Data>) -> Result<Ack, String> {
        let to = self
            .topics
            .publish
            .clone()
            .ok_or("the topic has no topic to publish to")?;
        let broker = self.broker.as_ref().ok_or("no MQTT broker is set")?;
        let Some(Data::Text(text)) = args.get("text") else {
            return Err("text is needed".into());
        };
        let retain = match args.get("retain") {
            Some(Data::Bool(b)) => *b,
            _ => self.topics.retain,
        };
        broker
            .publish(to.clone(), text.clone().into_bytes(), retain)
            .await?;
        Ok(Ack::Published(format!(
            "published to {to}{}; MQTT gives no answer of its own",
            if retain { ", retained" } else { "" }
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn filters_match_as_mqtt_says() {
        for (f, t) in [
            ("home/door", "home/door"),
            ("home/+/state", "home/kitchen/state"),
            ("home/+", "home/"),
            ("home/#", "home"),
            ("home/#", "home/a/b/c"),
            ("home/+/+", "home/a/b"),
            ("/+", "/finance"),
            ("$SYS/#", "$SYS/broker/uptime"),
            ("+", "x"),
            ("#", "a/b"),
        ] {
            assert!(matches(f, t), "{f} should match {t}");
        }
        for (f, t) in [
            ("home/door", "home/doors"),
            ("home/+/state", "home/kitchen/light/state"),
            ("home/+", "home"),
            ("home/+", "home/a/b"),
            ("+", "/finance"),
            ("home/#", "homes/a"),
            ("#", "$SYS/broker"),
            ("+/broker", "$SYS/broker"),
            ("home/kitchen", "home/+"),
        ] {
            assert!(!matches(f, t), "{f} should not match {t}");
        }
    }

    #[test]
    fn what_can_be_listened_to_and_published_to() {
        for ok in [
            "home/door",
            "home/+/state",
            "zigbee2mqtt/#",
            "/+",
            "$SYS/broker/uptime",
            "a/#",
        ] {
            assert_eq!(listen_problem(ok), None, "{ok}");
        }
        let problem = |t: &str| listen_problem(t).unwrap();
        assert!(problem("").contains("needed"));
        assert!(problem("#").contains("first level"));
        assert!(problem("+/state").contains("first level"));
        assert!(problem("home/a#").contains("stands alone"));
        assert!(problem("home/+x/state").contains("stands alone"));
        assert!(problem("home/#/state").contains("comes last"));
        assert!(problem(&"a".repeat(257)).contains("256"));
        assert!(problem("home/\u{0}").contains("control"));
        assert_eq!(listen_problem(&"ü".repeat(256)), None);
        assert_eq!(publish_problem("home/door/set"), None);
        assert!(publish_problem("home/+/set").unwrap().contains("one topic"));
    }

    #[test]
    fn messages_as_text_and_number() {
        assert_eq!(text_of(b"  ON\r\n"), ("ON".to_string(), false));
        assert_eq!(text_of(b"{\"a\": 1}"), ("{\"a\": 1}".to_string(), false));
        assert_eq!(text_of(b"caf\xC3\xA9 \xFF"), ("café \u{FFFD}".to_string(), false));
        assert_eq!(text_of(b""), (String::new(), false));
        let exact = "ž".repeat(limits::TOPIC_TEXT);
        assert_eq!(text_of(exact.as_bytes()), (exact.clone(), false));
        let (long, cut) = text_of(format!("{exact}x").as_bytes());
        assert!(cut);
        assert_eq!(long.chars().count(), limits::TOPIC_TEXT);
        assert!(long.ends_with("ž…"));

        assert_eq!(number_of("21.5"), Some(21.5));
        assert_eq!(number_of("-3"), Some(-3.0));
        assert_eq!(number_of("1e3"), Some(1000.0));
        assert_eq!(number_of("0"), Some(0.0));
        for not in [
            "", "ON", "+1", ".5", "1.", "0x10", "NaN", "inf", "1e999", "\"1\"", "1 2", "true", "21,5",
        ] {
            assert_eq!(number_of(not), None, "{not}");
        }
    }

    #[test]
    fn messages_are_taken_at_the_rate() {
        let t0 = Instant::now();
        let mut b = Bucket::new(t0);
        let burst = limits::TOPIC_BURST as usize;
        assert!((0..burst).all(|_| b.take(t0)));
        assert!(!b.take(t0), "the burst is used up");
        // A tenth of a second later, one more.
        let later = t0 + Duration::from_millis(100);
        assert!(b.take(later));
        assert!(!b.take(later));
        // A quiet spell fills it up again, never past the burst.
        let quiet = later + Duration::from_secs(60);
        assert!((0..burst).all(|_| b.take(quiet)));
        assert!(!b.take(quiet));
    }

    #[test]
    fn values_go_out_once_a_second_and_the_last_is_kept() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let m = |text: &str| Message {
            text: text.into(),
            number: number_of(text),
            at: 0,
        };
        let every = limits::TOPIC_VALUES_EVERY;
        let mut v = Values::default();
        assert_eq!(v.due(), None, "nothing waits while it is quiet");
        // The first message goes out at once; those in the same second wait,
        // the latest replacing the one before.
        assert_eq!(v.arrived(m("1"), t0), Some(m("1")));
        assert_eq!(v.due(), Some(t0 + every));
        assert_eq!(v.arrived(m("2"), at(300)), None);
        assert_eq!(v.arrived(m("3"), at(600)), None);
        assert_eq!(v.ended(at(900)), None, "not before the second ends");
        // The second ends: the latest goes out and starts the next one.
        assert_eq!(v.ended(t0 + every), Some(m("3")));
        assert_eq!(v.due(), Some(t0 + every * 2));
        assert_eq!(v.arrived(m("4"), at(1500)), None);
        assert_eq!(v.ended(t0 + every * 2), Some(m("4")));
        // A second with nothing new ends the stretch; the next message
        // goes out at once.
        assert_eq!(v.ended(t0 + every * 3), None);
        assert_eq!(v.due(), None);
        assert_eq!(v.arrived(m("5"), t0 + every * 4), Some(m("5")));
        v.clear();
        assert_eq!(v.due(), None);
        assert_eq!(v.arrived(m("6"), t0 + every * 4), Some(m("6")));
    }

    #[test]
    fn the_topics_entered() {
        let input = |v: Value| v.as_object().unwrap().clone();
        let (s, problems) = settings_from(&input(json!({"listen": " home/+/state ", "retain": true})));
        assert!(problems.is_empty());
        let t = Topics::of(&s);
        assert_eq!(t.listen, "home/+/state");
        assert_eq!(t.publish, None, "a topic with + has nothing to publish to");
        assert!(t.retain);
        assert!(
            model_for(&s)
                .unwrap()
                .command(PART, CAPABILITY, "publish")
                .is_none()
        );

        let (s, _) = settings_from(&input(json!({"listen": "garage/door"})));
        let t = Topics::of(&s);
        assert_eq!(t.publish.as_deref(), Some("garage/door"));
        assert!(!t.retain);
        let m = model_for(&s).unwrap();
        assert!(m.command(PART, CAPABILITY, "publish").is_some());
        assert_eq!(m.desc.id, DESCRIPTION);
        assert_eq!(m.desc.kind, "message_topic");

        let (s, _) = settings_from(&input(json!({"listen": "home/#", "publish": "home/set"})));
        assert_eq!(Topics::of(&s).publish.as_deref(), Some("home/set"));

        let (_, problems) = settings_from(&input(json!({"listen": "#", "publish": "a/+"})));
        assert_eq!(problems.len(), 2, "{problems:?}");

        let step = form_step(&s);
        assert_eq!(step.form.unwrap()["properties"]["publish"]["default"], "home/set");
        assert_eq!(suggested_name(&s), "home/#");
        let long: Settings = [("listen".to_string(), Value::from("a/".repeat(40)))].into();
        assert_eq!(suggested_name(&long).chars().count(), 60);
    }

    #[test]
    fn an_echo_is_expected_only_where_it_is_heard() {
        let inst = |listen: &str, publish: &str| Instance {
            id: "dev_t".into(),
            settings: [
                ("listen".to_string(), Value::from(listen)),
                ("publish".to_string(), Value::from(publish)),
            ]
            .into(),
            model: model_for(&Settings::new()).unwrap(),
            pin: None,
        };
        let args = BTreeMap::from([("text".to_string(), Data::Text(" open ".into()))]);
        assert_eq!(echo(&inst("garage/door", ""), &args).as_deref(), Some("open"));
        assert_eq!(
            echo(&inst("garage/#", "garage/door"), &args).as_deref(),
            Some("open")
        );
        assert_eq!(echo(&inst("garage/state", "garage/set"), &args), None);
        assert_eq!(echo(&inst("garage/+", ""), &args), None);
    }
}
