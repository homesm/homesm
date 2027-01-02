//! Trying a description on a real device before it is saved, for the
//! `describe` conversation: every value read once, each shown as it was
//! parsed beside what the device answered; one command sent and the
//! device's answer shown; with the time each request took and every error
//! in plain words. Nothing reaches the core: the requests and answers go
//! into the step's text, and a row per value into its table. Everything
//! fits the 4.5 s a set-up step may take.

use std::collections::BTreeMap;
use std::time::Duration;

use bytes::Bytes;
use homesm_base::Data;
use homesm_base::catalogue::{Catalogue, ValueDef, ValueType};
use homesm_protocol::{Cell, CellStatus, Column};
use serde_json::Value;
use tokio::time::Instant;

use crate::convert::{self, Transform};
use crate::desc::{CommandBinding, HttpMethod, Protocol, Sink, Source, Table, ValueBinding};
use crate::device::Instance;
use crate::http;
use crate::limits;
use crate::modbus;
use crate::mqtt::{self, BrokerHandle};

/// What a try found: a title, a line per request and answer, and a row
/// per value in the table.
#[derive(Debug)]
pub struct Report {
    pub title: String,
    pub lines: Vec<String>,
    pub table: homesm_protocol::Table,
}

impl Default for Report {
    fn default() -> Self {
        Report {
            title: String::new(),
            lines: Vec::new(),
            table: homesm_protocol::Table::new(vec![
                Column::new("value", "Value").key("value"),
                Column::new("result", "Result").key("result"),
                Column::new("read", "Read as").key("read"),
                Column::new("sent", "The device sent").key("sent"),
                Column::new("source", "From").key("source"),
                Column::new("time", "Time").key("time"),
            ]),
        }
    }
}

impl Report {
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    fn add(&mut self, row: Row) {
        let mut cells = vec![("value", Cell::text(row.value)), ("result", row.result)];
        cells.extend(row.read.map(|c| ("read", c)));
        cells.extend(row.sent.map(|s| ("sent", Cell::text(s))));
        cells.extend(row.source.map(|s| ("source", Cell::text(s))));
        cells.extend(row.time.map(|d| ("time", Cell::duration(d))));
        if !self.table.push(cells) {
            let note = format!(
                "Only the first {} values are in the table.",
                homesm_protocol::MAX_TABLE_ROWS
            );
            if !self.lines.contains(&note) {
                self.lines.push(note);
            }
        }
    }
}

/// A row of the report's table: what was read, and how it went.
struct Row {
    value: String,
    result: Cell,
    read: Option<Cell>,
    sent: Option<String>,
    source: Option<String>,
    time: Option<Duration>,
}

impl Row {
    fn new(value: String, status: CellStatus, text: Option<String>) -> Row {
        Row {
            value,
            result: Cell::status(status, text),
            read: None,
            sent: None,
            source: None,
            time: None,
        }
    }
    fn read(mut self, c: Cell) -> Row {
        self.read = Some(c);
        self
    }
    fn sent(mut self, s: String) -> Row {
        self.sent = Some(s);
        self
    }
    fn source(mut self, s: String) -> Row {
        self.source = Some(s);
        self
    }
    fn time(mut self, d: Option<Duration>) -> Row {
        self.time = d;
        self
    }
}

/// A value as people read it: the value's id, then its part and capability.
fn value_name(b: &ValueBinding) -> String {
    format!("{} ({}, {})", b.value, b.part, b.capability)
}

pub fn command_name(c: &CommandBinding) -> String {
    format!("{} ({}, {})", c.command, c.part, c.capability)
}

fn ms(d: Duration) -> String {
    let n = d.as_millis();
    if n < 10_000 {
        format!("{n} ms")
    } else {
        format!("{:.1} s", d.as_secs_f64())
    }
}

/// Cuts a text for showing, at a character boundary, saying how long it was.
fn cut(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut at = max;
    while !s.is_char_boundary(at) {
        at -= 1;
    }
    format!("{}… ({} characters in all)", &s[..at], s.chars().count())
}

/// What a device sent, as compact JSON; a text as it is.
fn show_raw(v: &Value) -> String {
    match v {
        Value::String(s) => cut(&format!("\"{s}\""), 120),
        v => cut(&v.to_string(), 120),
    }
}

fn show_answer(v: &Value) -> String {
    match v {
        Value::String(s) => cut(s, limits::TRY_ANSWER),
        v => cut(&v.to_string(), limits::TRY_ANSWER),
    }
}

fn show_bytes(b: &[u8]) -> String {
    show_answer(&convert::parse_payload(b))
}

fn show_data(d: &Data, def: &ValueDef) -> String {
    match d {
        Data::Bool(b) => b.to_string(),
        Data::Number(n) => {
            let n = convert::num(*n);
            match def.unit.as_deref().and_then(|u| Catalogue::get().units.unit(u)) {
                Some(u) => format!("{n} {}", u.symbol),
                None => n.to_string(),
            }
        }
        Data::Text(t) => format!("\"{t}\""),
        Data::Color(c) => serde_json::to_string(c).unwrap_or_default(),
        Data::Null => "nothing".into(),
    }
}

/// What a value must be, in words.
fn expected(def: &ValueDef) -> String {
    let range = |kind: &str| match (def.min, def.max) {
        (Some(a), Some(b)) => format!("{kind} from {} to {}", convert::num(a), convert::num(b)),
        (Some(a), None) => format!("{kind} of at least {}", convert::num(a)),
        (None, Some(b)) => format!("{kind} of at most {}", convert::num(b)),
        (None, None) => kind.to_owned(),
    };
    match def.kind {
        ValueType::Boolean => "true or false".into(),
        ValueType::Integer => range("a whole number"),
        ValueType::Number => range("a number"),
        ValueType::Enum if def.options.is_empty() => "one of the device's options".into(),
        ValueType::Enum => format!("one of {}", def.options.join(", ")),
        ValueType::Text => "a text of at most 256 bytes".into(),
        ValueType::Color => "a colour".into(),
        ValueType::Instant => "a time in milliseconds".into(),
        ValueType::Duration => "a duration such as PT2S".into(),
        ValueType::TimeOfDay => "a time of day such as 07:30".into(),
    }
}

/// Why a device's value does not become the catalogue's, step by step as
/// [`convert::to_catalogue`] reads it.
fn misfit(raw: &Value, t: &Transform, def: &ValueDef) -> String {
    if raw.is_null() {
        return "it is null".into();
    }
    let mut v = raw.clone();
    if let Some(bit) = t.bit {
        let Some(n) = convert::as_integer(&v) else {
            return "bit needs a whole number".into();
        };
        v = Value::Bool(((n as u64) >> bit) & 1 == 1);
    }
    if t.scale.is_some() || t.offset.is_some() {
        let Some(n) = convert::as_number(&v) else {
            return "scale and offset need a number".into();
        };
        v = convert::num(n * t.scale.unwrap_or(1.0) + t.offset.unwrap_or(0.0));
    }
    if t.mireds {
        match convert::as_number(&v) {
            Some(n) if n > 0.0 => v = convert::num(1.0e6 / n),
            _ => return "mireds need a positive number".into(),
        }
    }
    if !t.map.is_empty() {
        match t.map.iter().find(|e| convert::same(&e.device, &v)) {
            Some(e) => v = e.value.clone(),
            None => return format!("the map has no entry for {}", show_raw(&v)),
        }
    }
    format!("{} is not {}", show_raw(&v), expected(def))
}

/// A value as the catalogue has it, for the table: a number with its unit,
/// anything else as text.
fn data_cell(d: &Data, def: &ValueDef) -> Cell {
    match d {
        Data::Number(n) => Cell::number(*n, def.unit.as_deref()),
        d => Cell::text(show_data(d, def)),
    }
}

/// Where a value was missing: from an answer or a message it is a mistake;
/// a device that was not heard may not have said it yet.
#[derive(Clone, Copy)]
enum Missing {
    InAnswer,
    InMessage,
    Unheard,
}

/// The row of a value: as parsed, beside what the device sent and where it
/// came from. Answers whether it was read.
fn value_row(
    r: &mut Report,
    b: &ValueBinding,
    raw: Option<&Value>,
    source: String,
    time: Option<Duration>,
    missing: Missing,
) -> bool {
    let (row, read) = match raw {
        None => {
            let row = match missing {
                Missing::InAnswer => Row::new(
                    value_name(b),
                    CellStatus::Failed,
                    Some("Not in the answer".into()),
                ),
                Missing::InMessage => Row::new(
                    value_name(b),
                    CellStatus::Failed,
                    Some("Not in the message".into()),
                ),
                Missing::Unheard => {
                    Row::new(value_name(b), CellStatus::Warning, Some("Nothing heard".into()))
                }
            };
            (row, false)
        }
        Some(raw) => match convert::to_catalogue(raw, &b.transform, b.def) {
            Some(d) => {
                let row = Row::new(value_name(b), CellStatus::Ok, None).read(data_cell(&d, b.def));
                (row.sent(show_raw(raw)), true)
            }
            None => (
                Row::new(
                    value_name(b),
                    CellStatus::Failed,
                    Some(format!("Does not fit: {}", misfit(raw, &b.transform, b.def))),
                )
                .sent(show_raw(raw)),
                false,
            ),
        },
    };
    r.add(row.source(source).time(time));
    read
}

/// A text with the passwords a person entered hidden.
fn hide(inst: &Instance, text: &str) -> String {
    let mut out = text.to_owned();
    for (name, s) in &inst.model.desc.settings {
        if s.format != Some(crate::desc::SettingFormat::Password) {
            continue;
        }
        if let Some(p) = inst.setting(name).filter(|p| !p.is_empty()) {
            out = out.replace(&convert::url_encode(&p), "•••").replace(&p, "•••");
        }
    }
    out
}

fn method(m: HttpMethod) -> &'static str {
    match m {
        HttpMethod::Get => "GET",
        HttpMethod::Post => "POST",
        HttpMethod::Put => "PUT",
    }
}

fn table_name(t: Table) -> &'static str {
    match t {
        Table::Coil => "coil",
        Table::DiscreteInput => "discrete input",
        Table::InputRegister => "input register",
        Table::HoldingRegister => "holding register",
    }
}

fn summary(r: &mut Report, read: usize, all: usize, took: Duration) {
    r.title = if all == 0 {
        format!("Asked in {}", ms(took))
    } else if read == all {
        format!("All {all} values read in {}", ms(took))
    } else {
        format!("{read} of {all} values read in {}", ms(took))
    };
}

// ---------------------------------------------------------------- reading

/// Reads every value of the description once.
pub async fn read(inst: &Instance, broker: Option<BrokerHandle>, pace: &http::Paced) -> Report {
    let started = Instant::now();
    let deadline = started + limits::TRY;
    let mut r = Report::default();
    let outcome = match inst.model.desc.protocol {
        Protocol::Http => read_http(inst, deadline, pace, &mut r).await,
        Protocol::Modbus => read_modbus(inst, deadline, &mut r).await,
        Protocol::Mqtt => read_mqtt(inst, broker, &mut r).await,
        p => Err(format!("{} devices are not run by this module", p.as_str())),
    };
    match outcome {
        Ok(n) => summary(&mut r, n, inst.model.values.len(), started.elapsed()),
        Err(e) => {
            r.title = "The device could not be read".into();
            r.lines.push(capitalised(&e));
        }
    }
    r
}

fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    let mut out: String = match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    };
    if !out.ends_with('.') {
        out.push('.');
    }
    out
}

/// Rows for the values of a poll that did not read them, saying why.
fn not_read(r: &mut Report, values: &[&ValueBinding], poll: &str, why: &str) {
    for b in values {
        r.add(
            Row::new(value_name(b), CellStatus::Failed, Some(why.to_owned())).source(format!("poll {poll}")),
        );
    }
}

/// What a try says of the device's certificate: learnt for the try and kept
/// nowhere, or checked against the machine's root certificates.
fn certificate_line(target: &http::Target, learned: &std::sync::Mutex<Option<String>>, r: &mut Report) {
    if let Some(sha) = learned.lock().ok().and_then(|s| s.clone()) {
        r.lines.push(format!(
            "The device's certificate was accepted for this try and is not stored (SHA-256 {}…). When a \
             device is added, the one it shows then is remembered.",
            sha.get(..16).unwrap_or(&sha)
        ));
    } else if target.by_roots() {
        r.lines.push(format!(
            "The certificate of {} is checked against this machine's root certificates.",
            target.authority()
        ));
    }
}

async fn read_http(
    inst: &Instance,
    deadline: Instant,
    pace: &http::Paced,
    r: &mut Report,
) -> Result<usize, String> {
    let (target, learned) = http::Target::learning(inst)?;
    // A try is paced as the device would be: an answer 429's wait, and a
    // minute for a host written out.
    if let Some(why) = http::held(pace, target.at(), http::written_out(inst)) {
        return Err(why);
    }
    let read = read_polls(inst, &target, deadline, pace, r).await;
    certificate_line(&target, &learned, r);
    read
}

async fn read_polls(
    inst: &Instance,
    target: &http::Target,
    deadline: Instant,
    pace: &http::Paced,
    r: &mut Report,
) -> Result<usize, String> {
    let model = &inst.model;
    let mut read = 0;
    for (i, poll) in model.polls.iter().enumerate() {
        let id = &model.desc.polls[i].id;
        let path = http::path(inst, &poll.request.path, &BTreeMap::new())?;
        let shown = format!("{} {}", method(poll.request.method), hide(inst, &path));
        let body = match &poll.request.body {
            Some(b) => convert::render(b, &BTreeMap::new(), &[])?,
            None => None,
        };
        let values: Vec<&ValueBinding> = model
            .values
            .iter()
            .filter(|b| matches!(&b.source, Source::Http { poll, .. } if *poll == i))
            .collect();
        if Instant::now() >= deadline {
            r.lines.push(format!(
                "Poll {id}: {shown}: not asked; the 4.5 s for trying ran out."
            ));
            not_read(r, &values, id, "Not asked: the time ran out");
            continue;
        }
        let t0 = Instant::now();
        let answer = tokio::time::timeout_at(
            deadline,
            target.request(poll.request.method, &path, body.as_ref()),
        )
        .await;
        if let Ok(a) = &answer {
            http::note(
                pace,
                Some(inst.model.poll_floor),
                a.as_ref().ok().and_then(|a| a.retry_after),
            );
        }
        let a = match answer {
            Err(_) => {
                r.lines.push(format!(
                    "Poll {id}: {shown}: no answer within the 4.5 s for trying."
                ));
                not_read(r, &values, id, "No answer");
                continue;
            }
            Ok(Err(e)) => {
                let e = hide(inst, &e);
                r.lines.push(format!("Poll {id}: {shown}: {e}."));
                not_read(r, &values, id, &capitalised(&e));
                continue;
            }
            Ok(Ok(a)) => a,
        };
        let took = t0.elapsed();
        r.lines
            .push(format!("Poll {id}: {shown}: HTTP {} in {}.", a.status, ms(took)));
        r.lines.push(format!("Answer: {}", show_answer(&a.body)));
        if !(200..300).contains(&a.status) {
            r.lines.push(capitalised(&target.status_text(a.status)));
            not_read(r, &values, id, &format!("HTTP {}", a.status));
            continue;
        }
        for b in values {
            let Source::Http { pointer, .. } = &b.source else {
                continue;
            };
            let raw = convert::pointer(&a.body, Some(pointer));
            let source = if pointer.is_empty() {
                format!("{id}, the whole answer")
            } else {
                format!("{id} at {pointer}")
            };
            read += usize::from(value_row(r, b, raw, source, Some(took), Missing::InAnswer));
        }
    }
    Ok(read)
}

/// Reads one Modbus value into its row and answers whether it was read;
/// `Err` when the device cannot be reached at all.
async fn read_register(
    r: &mut Report,
    client: &mut modbus::Client,
    b: &ValueBinding,
    order: crate::desc::WordOrder,
    deadline: Instant,
) -> Result<bool, String> {
    let Source::Modbus {
        table, address, ty, ..
    } = &b.source
    else {
        r.add(Row::new(
            value_name(b),
            CellStatus::Failed,
            Some("Not a Modbus value".into()),
        ));
        return Ok(false);
    };
    let count = if table.is_bits() { 1 } else { ty.registers() };
    let place = format!("{} {address} (0x{address:04X})", table_name(*table));
    let t0 = Instant::now();
    let words = match tokio::time::timeout_at(deadline, client.read(*table, *address, count)).await {
        Err(_) => return Err("the 4.5 s for trying ran out".into()),
        Ok(Err(modbus::Error::Link(e))) => return Err(e),
        Ok(Err(e)) => {
            let row = Row::new(
                value_name(b),
                CellStatus::Failed,
                Some(capitalised(&e.to_string())),
            );
            r.add(row.source(place).time(Some(t0.elapsed())));
            return Ok(false);
        }
        Ok(Ok(w)) => w,
    };
    let took = t0.elapsed();
    let (raw, regs) = if table.is_bits() {
        let bit = words.first().copied().unwrap_or(0);
        (Some(Value::Bool(bit != 0)), bit.to_string())
    } else {
        let regs: Vec<String> = words.iter().map(|w| format!("0x{w:04X}")).collect();
        (modbus::decode(&words, *ty, order), regs.join(" "))
    };
    let kind = format!("{ty:?}").to_lowercase();
    match raw {
        None => {
            let row = Row::new(
                value_name(b),
                CellStatus::Failed,
                Some(format!("Not a {kind} number")),
            );
            r.add(row.sent(regs).source(place).time(Some(took)));
            Ok(false)
        }
        Some(raw) => {
            let source = format!("{place} = {regs} ({kind})");
            Ok(value_row(r, b, Some(&raw), source, Some(took), Missing::InAnswer))
        }
    }
}

async fn read_modbus(inst: &Instance, deadline: Instant, r: &mut Report) -> Result<usize, String> {
    let (host, port, unit, order) = modbus::place(inst)?;
    r.lines.push(format!("Modbus TCP at {host}:{port}, unit {unit}."));
    let mut client = modbus::Client::new(host, port, unit, inst.model.guarded);
    let mut read = 0;
    let values: Vec<&ValueBinding> = inst
        .model
        .values
        .iter()
        .filter(|b| matches!(b.source, Source::Modbus { .. }))
        .collect();
    for (k, b) in values.iter().enumerate() {
        match read_register(r, &mut client, b, order, deadline).await {
            Ok(ok) => read += usize::from(ok),
            Err(e) => {
                r.add(Row::new(value_name(b), CellStatus::Failed, Some(capitalised(&e))));
                if values.len() > k + 1 {
                    r.lines.push(format!(
                        "The other {} values were not read.",
                        values.len() - k - 1
                    ));
                }
                if read == 0 {
                    return Err(e);
                }
                break;
            }
        }
    }
    Ok(read)
}

/// The messages heard on a device's topics within `wait`, in order, each
/// with how long after the start it came.
async fn listen(listener: &mut mqtt::Listener, wait: Duration) -> Vec<(String, Bytes, Duration)> {
    let started = Instant::now();
    let until = started + wait;
    let mut heard = Vec::new();
    while heard.len() < limits::LISTEN_MESSAGES {
        match tokio::time::timeout_at(until, listener.messages.recv()).await {
            Ok(Some((topic, payload))) => heard.push((topic, payload, started.elapsed())),
            _ => break,
        }
    }
    heard
}

/// What the messages heard show, a row each: the availability, each value,
/// each event, with when it was heard.
fn mqtt_values(
    inst: &Instance,
    heard: &[(String, Bytes, Duration)],
    only: Option<(&str, &str)>,
    r: &mut Report,
) -> usize {
    let model = &inst.model;
    let last = |topic: &str| heard.iter().rev().find(|(t, _, _)| t == topic);
    if only.is_none()
        && let Some(a) = model
            .desc
            .connection
            .as_ref()
            .and_then(|c| c.mqtt.as_ref())
            .and_then(|m| m.availability.as_ref())
        && let Ok(topic) = inst.topic(&a.topic)
    {
        let name = "Availability".to_owned();
        match last(&topic) {
            None => r.add(Row::new(name, CellStatus::Warning, Some("Nothing heard".into())).source(topic)),
            Some((_, payload, at)) => {
                let body = convert::parse_payload(payload);
                let state = convert::pointer(&body, a.pointer.as_deref()).and_then(|raw| {
                    a.map
                        .as_ref()?
                        .iter()
                        .find(|e| convert::same(&e.device, raw))
                        .and_then(|e| e.value.as_bool())
                });
                let row = match state {
                    Some(true) => Row::new(name, CellStatus::Ok, None).read(Cell::text("online")),
                    Some(false) => Row::new(name, CellStatus::Warning, None).read(Cell::text("offline")),
                    None => Row::new(name, CellStatus::Failed, Some("Not in its map".into())),
                };
                r.add(row.sent(show_bytes(payload)).source(topic).time(Some(*at)));
            }
        }
    }
    let mut read = 0;
    for b in &model.values {
        let Source::Mqtt { topic, pointer } = &b.source else {
            continue;
        };
        if only.is_some_and(|(part, cap)| b.part != part || b.capability != cap) {
            continue;
        }
        let Ok(full) = inst.topic(topic) else {
            continue;
        };
        let source = match pointer.as_deref() {
            None | Some("") => full.clone(),
            Some(p) => format!("{full} at {p}"),
        };
        let Some((_, payload, at)) = last(&full) else {
            value_row(r, b, None, source, None, Missing::Unheard);
            continue;
        };
        let body = convert::parse_payload(payload);
        let raw = convert::pointer(&body, pointer.as_deref());
        read += usize::from(value_row(r, b, raw, source, Some(*at), Missing::InMessage));
    }
    if only.is_none() {
        for e in &model.events {
            let Ok(full) = inst.topic(&e.topic) else {
                continue;
            };
            let hits = heard
                .iter()
                .filter(|(t, payload, _)| {
                    *t == full
                        && convert::pointer(&convert::parse_payload(payload), e.pointer.as_deref())
                            .is_some_and(|raw| e.equals.as_ref().is_none_or(|want| convert::same(want, raw)))
                })
                .count();
            if hits > 0 {
                let name = format!("Event {} ({}, {})", e.event, e.part, e.capability);
                let heard = if hits == 1 {
                    "Heard once".to_owned()
                } else {
                    format!("Heard {hits} times")
                };
                r.add(Row::new(name, CellStatus::Ok, Some(heard)).source(full));
            }
        }
    }
    read
}

fn heard_lines(heard: &[(String, Bytes, Duration)], lines: &mut Vec<String>) {
    for (topic, payload, at) in heard {
        lines.push(format!("{topic} after {}: {}", ms(*at), show_bytes(payload)));
    }
}

async fn read_mqtt(inst: &Instance, broker: Option<BrokerHandle>, r: &mut Report) -> Result<usize, String> {
    let broker = broker.ok_or("no MQTT broker is set; set it with \"Set the MQTT broker\" first")?;
    let topics = mqtt::topics(inst)?;
    let mut listener = broker.listen(topics.clone()).await?;
    let heard = listen(&mut listener, limits::MQTT_LISTEN).await;
    drop(listener);
    r.lines.push(format!(
        "Listened for 3 s at {} on {}.",
        broker.place(),
        topics.join(", ")
    ));
    if heard.is_empty() {
        r.lines.push(
            "Nothing was heard. Check the topic; a device that reports rarely can be asked with one of its commands."
                .into(),
        );
    }
    heard_lines(&heard, &mut r.lines);
    Ok(mqtt_values(inst, &heard, None, r))
}

// ---------------------------------------------------------------- commands

/// Sends one command and shows what the device answered.
pub async fn send(
    inst: &Instance,
    cmd: usize,
    args: &BTreeMap<String, Data>,
    broker: Option<BrokerHandle>,
) -> Report {
    let started = Instant::now();
    let deadline = started + limits::TRY;
    let mut r = Report::default();
    let Some(c) = inst.model.commands.get(cmd) else {
        r.title = "There is no such command".into();
        return r;
    };
    let with = if args.is_empty() {
        String::new()
    } else {
        let list: Vec<String> = args
            .iter()
            .map(|(k, v)| format!("{k} = {}", serde_json::to_string(v).unwrap_or_default()))
            .collect();
        format!(" with {}", list.join(", "))
    };
    r.lines.push(format!("Command {}{with}.", command_name(c)));
    let outcome = match &c.sink {
        Sink::Http(_) => send_http(inst, c, args, deadline, &mut r).await,
        Sink::Modbus(_) => send_modbus(inst, c, args, deadline, &mut r).await,
        Sink::Mqtt(_) => send_mqtt(inst, c, args, broker, &mut r).await,
    };
    match outcome {
        Ok(()) => r.title = format!("Sent {} in {}", c.command, ms(started.elapsed())),
        Err(e) => {
            r.title = format!("{} was not taken", c.command);
            r.lines.push(capitalised(&e));
        }
    }
    r
}

async fn send_http(
    inst: &Instance,
    c: &CommandBinding,
    args: &BTreeMap<String, Data>,
    deadline: Instant,
    r: &mut Report,
) -> Result<(), String> {
    let Sink::Http(req) = &c.sink else {
        return Err("not an HTTP command".into());
    };
    let (target, learned) = http::Target::learning(inst)?;
    let path = http::path(inst, &req.path, args)?;
    let body = match &req.body {
        Some(t) => convert::render(t, args, &c.def.args)?,
        None => None,
    };
    let shown = format!("{} {}", method(req.method), hide(inst, &path));
    let sent = match &body {
        Some(b) => format!("{shown} with {}", show_answer(b)),
        None => shown,
    };
    let t0 = Instant::now();
    let a = match tokio::time::timeout_at(deadline, target.request(req.method, &path, body.as_ref())).await {
        Err(_) => return Err(format!("{sent}: no answer within the 4.5 s for trying")),
        Ok(Err(e)) => return Err(format!("{sent}: {}", hide(inst, &e))),
        Ok(Ok(a)) => a,
    };
    let took = t0.elapsed();
    r.lines
        .push(format!("{sent}: HTTP {} in {}.", a.status, ms(took)));
    r.lines.push(format!("Answer: {}", show_answer(&a.body)));
    certificate_line(&target, &learned, r);
    if !(200..300).contains(&a.status) {
        return Err(target.status_text(a.status));
    }
    // The answer often carries the new state, read as the module reads it.
    let mut any = false;
    for b in &inst.model.values {
        if b.part == c.part
            && b.capability == c.capability
            && let Source::Http { pointer, .. } = &b.source
            && !pointer.is_empty()
            && let Some(raw) = a.body.pointer(pointer)
        {
            any = true;
            let source = format!("the answer at {pointer}");
            value_row(r, b, Some(raw), source, Some(took), Missing::InAnswer);
        }
    }
    if !any {
        r.lines
            .push("The answer does not show the new state; the module reads it again with the polls.".into());
    }
    Ok(())
}

async fn send_modbus(
    inst: &Instance,
    c: &CommandBinding,
    args: &BTreeMap<String, Data>,
    deadline: Instant,
    r: &mut Report,
) -> Result<(), String> {
    let Sink::Modbus(w) = &c.sink else {
        return Err("not a Modbus command".into());
    };
    let (host, port, unit, order) = modbus::place(inst)?;
    let value = convert::render(&w.value, args, &c.def.args)?.ok_or("the command needs its argument")?;
    let pdu = modbus::write_pdu(w, &value, order)?;
    let table = match w.table {
        crate::desc::WriteTable::Coil => "coil",
        crate::desc::WriteTable::HoldingRegister => "holding register",
    };
    let shown = format!(
        "{value} to {table} {} (0x{:04X}) at {host}:{port}, unit {unit}",
        w.address, w.address
    );
    let mut client = modbus::Client::new(host, port, unit, inst.model.guarded);
    let t0 = Instant::now();
    match tokio::time::timeout_at(deadline, client.write(pdu)).await {
        Err(_) => return Err(format!("writing {shown}: no answer within the 4.5 s for trying")),
        Ok(Err(e)) => return Err(format!("writing {shown}: {e}")),
        Ok(Ok(())) => r
            .lines
            .push(format!("Wrote {shown}: acknowledged in {}.", ms(t0.elapsed()))),
    }
    let back: Vec<&ValueBinding> = inst
        .model
        .values
        .iter()
        .filter(|b| {
            b.part == c.part && b.capability == c.capability && matches!(b.source, Source::Modbus { .. })
        })
        .collect();
    // Read back: a row each.
    for b in back {
        if let Err(e) = read_register(r, &mut client, b, order, deadline).await {
            r.add(Row::new(value_name(b), CellStatus::Failed, Some(capitalised(&e))));
            break;
        }
    }
    Ok(())
}

async fn send_mqtt(
    inst: &Instance,
    c: &CommandBinding,
    args: &BTreeMap<String, Data>,
    broker: Option<BrokerHandle>,
    r: &mut Report,
) -> Result<(), String> {
    let Sink::Mqtt(w) = &c.sink else {
        return Err("not an MQTT command".into());
    };
    let broker = broker.ok_or("no MQTT broker is set; set it with \"Set the MQTT broker\" first")?;
    let topic = inst.topic(&w.topic)?;
    let payload = convert::render(&w.payload, args, &c.def.args)?.unwrap_or(Value::Null);
    let bytes = convert::payload_bytes(&payload);
    // Listen first, so that the device's answer to the command is heard.
    let mut listener = broker.listen(mqtt::topics(inst)?).await?;
    let retain = w.retain.unwrap_or(false);
    broker.publish(topic.clone(), bytes.clone(), retain).await?;
    r.lines.push(format!(
        "Published {} to {topic}{}; MQTT gives no answer of its own.",
        show_bytes(&bytes),
        if retain { ", retained" } else { "" }
    ));
    let heard = listen(&mut listener, limits::MQTT_LISTEN).await;
    drop(listener);
    if heard.is_empty() {
        r.lines.push("The device said nothing within 3 s.".into());
    } else {
        r.lines.push("Heard within 3 s:".into());
        heard_lines(&heard, &mut r.lines);
        mqtt_values(inst, &heard, Some((&c.part, &c.capability)), r);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn def(cap: &str, value: &str) -> &'static ValueDef {
        Catalogue::get().capability(cap).unwrap().value(value).unwrap()
    }

    #[test]
    fn values_are_shown_with_what_they_came_from() {
        let power = def("power_measurement", "power");
        assert_eq!(show_data(&Data::Number(12.5), power), "12.5 W");
        let on = def("onoff", "on");
        let t = Transform {
            map: serde_json::from_value(json!([{"device": "ON", "value": true}])).unwrap(),
            ..Default::default()
        };
        assert_eq!(
            misfit(&json!("MAYBE"), &t, on),
            "the map has no entry for \"MAYBE\""
        );
        assert_eq!(
            misfit(&json!("x"), &Transform::default(), power),
            "\"x\" is not a number from -1000000 to 1000000"
        );
        let scaled = Transform {
            scale: Some(1000.0),
            ..Default::default()
        };
        assert_eq!(
            misfit(&json!([1]), &scaled, power),
            "scale and offset need a number"
        );
        assert!(cut(&"a".repeat(3000), 10).starts_with("aaaaaaaaaa… (3000"));
        assert_eq!(ms(Duration::from_millis(42)), "42 ms");
    }
}
