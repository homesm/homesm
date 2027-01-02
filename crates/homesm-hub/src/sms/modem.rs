//! The task that holds the modem's port while text messages are on: it
//! starts the modem's session (the SIM, PDU mode, new-message reports),
//! follows its registration, reads its signal, sends the messages given to
//! it one after the other, reads what arrives and deletes it, and rings a
//! number when asked. When the port fails it closes it and tries again.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::Notifier;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until};

use super::at::{self, At, AtError};
use super::{MODEM_DEVICE, MODEM_PART, pdu, port};
use crate::Note;

/// Messages waiting for the task, at most.
pub const QUEUE: usize = 16;
/// Reports of new messages waiting to be read, at most; past it the
/// task lists every unread message once the reports are read.
const TO_READ: usize = 32;
/// The signal is read this often.
pub const SIGNAL_EVERY: Duration = Duration::from_secs(5 * 60);
/// A call rings this long, then the task hangs up.
pub const RING: Duration = Duration::from_secs(20);
/// Calls in any hour, at most.
pub const CALLS_PER_HOUR: usize = 10;
/// How long a part may take to reach the network, at most (27.005 allows
/// the modem a minute).
const SUBMIT_WAIT: Duration = Duration::from_secs(60);
/// Pauses before trying the port again, growing with each failure.
const BACKOFF_S: [u64; 6] = [1, 2, 5, 10, 30, 60];
/// Pauses before a part the network refused for a while is tried again.
const RETRIES: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(20),
];
/// What the set-up flow may take to try the modem.
pub const PROBE: Duration = Duration::from_millis(4000);
const SHORT: Duration = Duration::from_secs(2);
const MEDIUM: Duration = Duration::from_secs(5);
const LONG: Duration = Duration::from_secs(10);

/// Where the modem is.
#[derive(Debug, Clone)]
pub struct Config {
    /// A port given with `--modem`; else the modem is found on USB.
    pub port: Option<PathBuf>,
    pub sys: PathBuf,
    pub dev: PathBuf,
    /// The SIM's PIN, when it needs one.
    pub pin: Option<String>,
}

/// A message to send.
#[derive(Debug)]
pub struct Job {
    /// The command's operation; none for the set-up flow's first message.
    pub op: Option<String>,
    /// The set-up flow waiting for it.
    pub flow: Option<String>,
    pub number: String,
    pub parts: Vec<pdu::Part>,
    pub deadline: Instant,
    /// Ring the number after the message.
    pub ring: bool,
    pub done: usize,
    pub tries: usize,
    pub not_before: Instant,
}

pub enum ToModem {
    Send(Box<Job>),
}

/// The modem when it can be used.
#[derive(Debug, Clone, PartialEq)]
pub struct Ready {
    pub model: Option<String>,
    pub registered: bool,
    pub operator: Option<String>,
    /// The SIM's message store, when full: (used, total).
    pub full: Option<(u32, u32)>,
}

#[derive(Debug)]
pub enum FromModem {
    /// The modem can be used, or why not.
    Status(Result<Ready, String>),
    /// A message arrived (its first part, for a long one).
    Received {
        from: String,
        numeric: bool,
        text: String,
    },
    /// A message was sent (the evidence), or why not: for the command's
    /// operation, or the set-up flow that waits for it.
    Ended {
        op: Option<String>,
        flow: Option<String>,
        result: Result<String, String>,
    },
    /// The SIM refused the PIN kept for it: it must not be tried again.
    PinRefused,
}

/// Why the SIM cannot be used.
#[derive(Debug, Clone, PartialEq)]
pub enum Sim {
    NeedsPin,
    PinRefused,
    Other(String),
}

impl Sim {
    pub fn words(&self) -> String {
        match self {
            Sim::NeedsPin => "the SIM asks for its PIN".into(),
            Sim::PinRefused => {
                "the SIM did not take its PIN (after three wrong PINs a SIM locks itself and needs its PUK)"
                    .into()
            }
            Sim::Other(s) => s.clone(),
        }
    }
}

fn sim_words(e: &str) -> String {
    match at::error_code(e) {
        Some(10) => "there is no SIM in the modem".into(),
        Some(13) | Some(15) => "the SIM does not work".into(),
        Some(14) => "the SIM is busy; it may still be starting".into(),
        _ => format!("the SIM cannot be read ({e})"),
    }
}

/// Says hello on an opened port: `AT` until it answers, echo off,
/// numeric errors; gives the model.
pub async fn hello<T: AsyncRead + AsyncWrite + Unpin>(
    at: &mut At<T>,
    path: &Path,
) -> Result<Option<String>, String> {
    let mut alive = false;
    for _ in 0..3 {
        match at.command("AT", Duration::from_secs(1)).await {
            Ok(_) => {
                alive = true;
                break;
            }
            Err(AtError::Io(e)) => return Err(port::explain(path, &e)),
            Err(_) => {}
        }
    }
    if !alive {
        return Err(format!("the modem does not answer on {}", path.display()));
    }
    for cmd in ["ATE0", "AT+CMEE=1"] {
        if let Err(AtError::Io(e)) = at.command(cmd, SHORT).await {
            return Err(port::explain(path, &e));
        }
    }
    Ok(at
        .command("AT+CGMM", SHORT)
        .await
        .ok()
        .and_then(|l| l.into_iter().next())
        .filter(|m| !m.is_empty() && m.len() <= 60))
}

async fn sim_state<T: AsyncRead + AsyncWrite + Unpin>(at: &mut At<T>) -> Result<String, Sim> {
    match at.command("AT+CPIN?", MEDIUM).await {
        Ok(lines) => Ok(lines
            .iter()
            .find_map(|l| l.strip_prefix("+CPIN:"))
            .map(|s| s.trim().to_owned())
            .unwrap_or_default()),
        Err(AtError::Refused(e)) => Err(Sim::Other(sim_words(&e))),
        Err(e) => Err(Sim::Other(e.to_string())),
    }
}

/// Makes the SIM ready, entering the PIN once when it asks for it.
pub async fn unlock<T: AsyncRead + AsyncWrite + Unpin>(at: &mut At<T>, pin: Option<&str>) -> Result<(), Sim> {
    match sim_state(at).await?.as_str() {
        "READY" => Ok(()),
        "SIM PIN" => {
            let Some(pin) = pin else {
                return Err(Sim::NeedsPin);
            };
            match at.command(&format!("AT+CPIN=\"{pin}\""), LONG).await {
                Ok(_) => {}
                Err(AtError::Refused(_)) => return Err(Sim::PinRefused),
                Err(e) => return Err(Sim::Other(e.to_string())),
            }
            for _ in 0..5 {
                if sim_state(at).await.as_deref() == Ok("READY") {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            Err(Sim::Other("the SIM took its PIN but is not ready yet".into()))
        }
        "SIM PUK" => Err(Sim::Other(
            "the SIM is locked after wrong PINs: unlock it with its PUK in a phone".into(),
        )),
        other => Err(Sim::Other(format!("the SIM is not ready ({other})"))),
    }
}

/// What the set-up flow learns from trying the modem.
#[derive(Debug, Clone, PartialEq)]
pub struct Probed {
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProbeFailed {
    Sim(Sim),
    Other(String),
}

impl ProbeFailed {
    pub fn words(&self) -> String {
        match self {
            ProbeFailed::Sim(s) => s.words(),
            ProbeFailed::Other(s) => s.clone(),
        }
    }
}

/// Where the modem's port is, with what is known when there is none.
/// Whether a modem is fitted is asked once (`fitted` keeps it), not at
/// every try.
async fn find(cfg: &Config, fitted: &mut Option<Option<bool>>) -> Result<PathBuf, String> {
    if let Some(p) = &cfg.port {
        return Ok(p.clone());
    }
    match port::find(&cfg.sys, &cfg.dev) {
        Ok(p) => Ok(p),
        Err(e) if e.contains("not on USB") => {
            if fitted.is_none() {
                *fitted = Some(port::fitted().await);
            }
            Err(match (*fitted).flatten() {
                Some(true) => {
                    "the hub's LTE modem is fitted but off: turn it on on the hub's own LTE page".into()
                }
                Some(false) => "this hub has no LTE modem".into(),
                None => "no LTE modem was found on USB".into(),
            })
        }
        Err(e) => Err(e),
    }
}

/// Tries the modem for the set-up flow: the port, an answer, the SIM (with
/// the PIN given, entered once). The port is closed again.
pub async fn probe(cfg: &Config, pin: Option<&str>) -> Result<Probed, ProbeFailed> {
    let work = async {
        let path = find(cfg, &mut None).await.map_err(ProbeFailed::Other)?;
        let serial = port::open(&path).map_err(|e| ProbeFailed::Other(port::explain(&path, &e)))?;
        let mut at = At::new(serial);
        let model = hello(&mut at, &path).await.map_err(ProbeFailed::Other)?;
        unlock(&mut at, pin).await.map_err(ProbeFailed::Sim)?;
        Ok(Probed { model })
    };
    tokio::time::timeout(PROBE, work)
        .await
        .unwrap_or_else(|_| Err(ProbeFailed::Other("the modem did not answer in time".into())))
}

/// Words for a part the network or the modem refused (27.005 3.2.5, and
/// the network's causes of 24.011).
fn refusal(e: &str) -> String {
    let why = match at::error_code(e) {
        Some(1) => "the number does not exist",
        Some(8) | Some(10) => "the operator barred the message",
        Some(21) => "the network rejected the message",
        Some(27) | Some(28) | Some(30) => "the number cannot be reached",
        Some(50) => "the SIM's plan has no text messages",
        Some(310) => "there is no SIM in the modem",
        Some(311) => "the SIM asks for its PIN",
        Some(322) => "the SIM's message memory is full",
        Some(330) => "the SIM names no message centre (SMSC)",
        Some(331) => "the modem has no network",
        Some(332) => "the network did not answer in time",
        _ => return format!("the modem refused the message ({e})"),
    };
    format!("{why} ({e})")
}

/// Refusals that pass: the network's congestion, a busy SIM, no network
/// for a moment, a time-out, an unknown error.
fn passing(e: &str) -> bool {
    matches!(
        at::error_code(e),
        None | Some(38 | 41 | 42 | 47 | 314 | 331 | 332 | 500)
    )
}

/// `+CREG: 1`, `+CREG: 0,1` (from `AT+CREG?`): the registration state.
fn registration(fields: &str, query: bool) -> Option<u8> {
    let v: Vec<&str> = fields.split(',').map(str::trim).collect();
    let stat = if query { v.get(1) } else { v.first() };
    stat.and_then(|s| s.parse().ok())
}

fn registered(stat: Option<u8>) -> bool {
    matches!(stat, Some(1 | 5 | 6 | 7))
}

/// `"SM",3`: the store and the index of a new message.
fn new_message(fields: &str) -> Option<(String, u32)> {
    let (mem, index) = fields.trim().rsplit_once(',')?;
    Some((
        mem.trim().trim_matches('"').to_owned(),
        index.trim().parse().ok()?,
    ))
}

/// Pairs of `+CMGL: <index>,...` and the PDU after it.
fn listed(lines: &[String]) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    let mut it = lines.iter().peekable();
    while let Some(l) = it.next() {
        if let Some(rest) = l.strip_prefix("+CMGL:")
            && let Some(index) = rest.split(',').next().and_then(|i| i.trim().parse().ok())
            && let Some(pdu) = it.next_if(|n| !n.starts_with('+'))
        {
            out.push((index, pdu.clone()));
        }
    }
    out
}

pub struct Task<T> {
    cfg: Config,
    notifier: Notifier,
    out: mpsc::Sender<Note>,
    queue: VecDeque<Job>,
    to_read: VecDeque<(String, u32)>,
    list_all: bool,
    status: Option<Result<Ready, String>>,
    /// The reason the modem cannot be used now, for messages that wait.
    problem: Option<String>,
    model: Option<String>,
    creg: Option<u8>,
    cereg: Option<u8>,
    operator: Option<String>,
    mem: Option<String>,
    full: Option<(u32, u32)>,
    pin_refused: bool,
    fitted: Option<Option<bool>>,
    calls: VecDeque<Instant>,
    hangup_at: Option<Instant>,
    _io: std::marker::PhantomData<T>,
}

async fn sleep_opt(at: Option<Instant>) {
    match at {
        Some(t) => sleep_until(t).await,
        None => std::future::pending().await,
    }
}

impl Task<port::Serial> {
    pub fn new(cfg: Config, notifier: Notifier, out: mpsc::Sender<Note>) -> Self {
        Task {
            cfg,
            notifier,
            out,
            queue: VecDeque::new(),
            to_read: VecDeque::new(),
            list_all: false,
            status: None,
            problem: None,
            model: None,
            creg: None,
            cereg: None,
            operator: None,
            mem: None,
            full: None,
            pin_refused: false,
            fitted: None,
            calls: VecDeque::new(),
            hangup_at: None,
            _io: std::marker::PhantomData,
        }
    }

    /// Serves the modem until the module stops the task.
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToModem>) {
        let mut failures = 0usize;
        loop {
            match self.open().await {
                Ok((mut at, path)) => {
                    failures = 0;
                    tracing::info!("text messages: the modem answers on {}", path.display());
                    match self.serve(&mut at, &mut rx).await {
                        None => return,
                        Some(why) => self.set_problem(why).await,
                    }
                }
                Err(why) => self.set_problem(why).await,
            }
            let pause = Duration::from_secs(BACKOFF_S[failures.min(BACKOFF_S.len() - 1)]);
            failures += 1;
            let until = Instant::now() + pause;
            loop {
                let expiry = self.next_expiry();
                tokio::select! {
                    _ = sleep_until(until) => break,
                    j = rx.recv() => match j {
                        Some(ToModem::Send(j)) => self.take(*j).await,
                        None => return,
                    },
                    _ = sleep_opt(expiry) => self.expire().await,
                }
            }
        }
    }

    async fn open(&mut self) -> Result<(At<port::Serial>, PathBuf), String> {
        let path = find(&self.cfg, &mut self.fitted).await?;
        let serial = port::open(&path).map_err(|e| port::explain(&path, &e))?;
        let mut at = At::new(serial);
        self.model = hello(&mut at, &path).await?;
        let pin = self.cfg.pin.clone().filter(|_| !self.pin_refused);
        match unlock(&mut at, pin.as_deref()).await {
            Ok(()) => {}
            Err(Sim::PinRefused) => {
                self.pin_refused = true;
                let _ = self.out.send(Note::Sms(FromModem::PinRefused)).await;
                return Err(format!(
                    "{}; give it again under \"Choose the hub's light ring, buzzer, buttons and modem\"",
                    Sim::PinRefused.words()
                ));
            }
            Err(Sim::NeedsPin) => {
                return Err(
                    "the SIM asks for its PIN: give it under \"Choose the hub's light ring, buzzer, buttons and modem\""
                        .into(),
                );
            }
            Err(s) => return Err(s.words()),
        }
        self.session(&mut at).await.map_err(|e| match e {
            AtError::Refused(r) => format!("the modem does not start its text messages yet ({r})"),
            other => other.to_string(),
        })?;
        Ok((at, path))
    }
}

impl<T: AsyncRead + AsyncWrite + Unpin> Task<T> {
    /// The modem's session for messages: PDU mode, a report of each new
    /// message stored, registration reported when it changes; then what it
    /// knows now, and the unread messages it holds.
    async fn session(&mut self, at: &mut At<T>) -> Result<(), AtError> {
        at.command("AT+CMGF=0", MEDIUM).await?;
        at.command("AT+CNMI=2,1,0,0,0", MEDIUM).await?;
        if let Ok(lines) = at.command("AT+CPMS?", MEDIUM).await {
            self.storage(&lines);
        }
        for cmd in ["AT+CREG=1", "AT+CEREG=1"] {
            if let Err(e @ (AtError::Io(_) | AtError::Timeout)) = at.command(cmd, SHORT).await {
                return Err(e);
            }
        }
        self.creg = query_registration(at, "AT+CREG?", "+CREG:").await?;
        self.cereg = query_registration(at, "AT+CEREG?", "+CEREG:").await?;
        self.operator(at).await?;
        self.signal(at).await?;
        self.list_all = true;
        self.publish().await;
        Ok(())
    }

    fn storage(&mut self, lines: &[String]) {
        // +CPMS: "SM",3,20,"SM",3,20,"SM",3,20
        if let Some(rest) = lines.iter().find_map(|l| l.strip_prefix("+CPMS:")) {
            let v: Vec<&str> = rest.split(',').map(str::trim).collect();
            self.mem = v.first().map(|m| m.trim_matches('"').to_owned());
            let used = v.get(1).and_then(|x| x.parse().ok());
            let total = v.get(2).and_then(|x| x.parse().ok());
            self.full = match (used, total) {
                (Some(u), Some(t)) if t > 0 && u >= t => Some((u, t)),
                _ => None,
            };
        }
    }

    async fn operator(&mut self, at: &mut At<T>) -> Result<(), AtError> {
        match at.command("AT+COPS?", LONG).await {
            Ok(lines) => {
                self.operator = lines
                    .iter()
                    .find_map(|l| l.strip_prefix("+COPS:"))
                    .and_then(|r| r.split(',').nth(2))
                    .map(|o| o.trim().trim_matches('"').to_owned())
                    .filter(|o| !o.is_empty() && o.len() <= 60);
                Ok(())
            }
            Err(e @ (AtError::Io(_) | AtError::Timeout)) => Err(e),
            Err(_) => Ok(()),
        }
    }

    /// Reads the signal: `+CSQ: <rssi>,<ber>`, rssi 0 to 31 (-113 to -51 dBm), 99 unknown.
    async fn signal(&mut self, at: &mut At<T>) -> Result<(), AtError> {
        match at.command("AT+CSQ", MEDIUM).await {
            Ok(lines) => {
                let rssi: Option<i32> = lines
                    .iter()
                    .find_map(|l| l.strip_prefix("+CSQ:"))
                    .and_then(|r| r.split(',').next())
                    .and_then(|v| v.trim().parse().ok())
                    .filter(|v| (0..=31).contains(v));
                if let Some(r) = rssi {
                    self.notifier.value(
                        MODEM_DEVICE,
                        MODEM_PART,
                        "signal",
                        "strength",
                        Data::Number(f64::from(-113 + 2 * r)),
                    );
                    self.notifier.value(
                        MODEM_DEVICE,
                        MODEM_PART,
                        "signal",
                        "quality",
                        Data::Number(f64::from((r * 100 + 15) / 31)),
                    );
                }
                Ok(())
            }
            Err(e @ (AtError::Io(_) | AtError::Timeout)) => Err(e),
            Err(_) => Ok(()),
        }
    }

    fn ready(&self) -> Ready {
        Ready {
            model: self.model.clone(),
            registered: registered(self.creg) || registered(self.cereg),
            operator: self.operator.clone(),
            full: self.full,
        }
    }

    async fn publish(&mut self) {
        let s = Ok(self.ready());
        self.problem = None;
        if self.status.as_ref() != Some(&s) {
            self.status = Some(s.clone());
            let _ = self.out.send(Note::Sms(FromModem::Status(s))).await;
        }
    }

    async fn set_problem(&mut self, why: String) {
        self.problem = Some(why.clone());
        let s = Err(why);
        if self.status.as_ref() != Some(&s) {
            if let Err(w) = &s {
                tracing::warn!("text messages: {w}");
            }
            self.status = Some(s.clone());
            let _ = self.out.send(Note::Sms(FromModem::Status(s))).await;
        }
    }

    fn can_send(&self) -> bool {
        self.problem.is_none() && (registered(self.creg) || registered(self.cereg))
    }

    /// Serves the open port until it fails (the reason) or the module
    /// stops the task (`None`).
    async fn serve(&mut self, at: &mut At<T>, rx: &mut mpsc::Receiver<ToModem>) -> Option<String> {
        let gone = |e: &dyn std::fmt::Display| {
            format!("the modem stopped answering ({e}); it may have been switched off or reset")
        };
        let mut signal_at = Instant::now() + SIGNAL_EVERY;
        loop {
            // What the modem said while a command ran is handled before waiting.
            while !at.unsolicited.is_empty() || at.overflowed || self.list_all || !self.to_read.is_empty() {
                if let Err(e) = self.unsolicited(at).await {
                    return Some(e);
                }
                if let Err(e) = self.read_waiting(at).await {
                    return Some(gone(&e));
                }
            }
            let now = Instant::now();
            if self.can_send() && self.queue.front().is_some_and(|j| j.not_before <= now) {
                if let Err(e) = self.send_front(at).await {
                    return Some(gone(&e));
                }
                continue;
            }
            let expiry = self.next_expiry();
            let retry = self
                .queue
                .front()
                .filter(|_| self.can_send())
                .map(|j| j.not_before);
            tokio::select! {
                l = at.line() => match l {
                    Ok(l) => {
                        if !at::is_stray(&l) {
                            at.unsolicited.push_back(l);
                        }
                    }
                    Err(e) => return Some(gone(&e)),
                },
                j = rx.recv() => match j {
                    Some(ToModem::Send(j)) => self.take(*j).await,
                    None => return None,
                },
                _ = sleep_until(signal_at) => {
                    signal_at = Instant::now() + SIGNAL_EVERY;
                    if let Err(e) = self.signal(at).await {
                        return Some(gone(&e));
                    }
                }
                _ = sleep_opt(self.hangup_at) => {
                    self.hangup_at = None;
                    if let Err(AtError::Io(e)) = at.command("AT+CHUP", MEDIUM).await {
                        return Some(gone(&e));
                    }
                }
                _ = sleep_opt(expiry) => self.expire().await,
                _ = sleep_opt(retry) => {}
            }
        }
    }

    /// What the modem said by itself.
    async fn unsolicited(&mut self, at: &mut At<T>) -> Result<(), String> {
        if at.overflowed {
            at.overflowed = false;
            self.list_all = true;
        }
        let mut changed = false;
        while let Some(l) = at.unsolicited.pop_front() {
            if let Some(r) = l.strip_prefix("+CMTI:") {
                match new_message(r) {
                    Some(m) if self.to_read.len() < TO_READ => self.to_read.push_back(m),
                    _ => self.list_all = true,
                }
            } else if let Some(r) = l.strip_prefix("+CREG:") {
                let s = registration(r, false);
                changed |= s != self.creg;
                self.creg = s;
            } else if let Some(r) = l.strip_prefix("+CEREG:") {
                let s = registration(r, false);
                changed |= s != self.cereg;
                self.cereg = s;
            } else if let Some(r) = l.strip_prefix("+CPIN:") {
                if r.trim() != "READY" {
                    return Err(format!("the SIM went away or locked itself ({})", r.trim()));
                }
            } else if l == "RDY" {
                return Err("the modem started again".into());
            } else if ["NO CARRIER", "BUSY", "NO ANSWER"].contains(&l.as_str())
                || l.starts_with("VOICE CALL: END")
            {
                self.hangup_at = None;
            }
        }
        if changed {
            let _ = self.operator(at).await;
            let _ = self.signal(at).await;
            self.publish().await;
        }
        Ok(())
    }

    /// Reads the messages the modem reported (or all unread ones), gives
    /// each to the module and deletes it.
    async fn read_waiting(&mut self, at: &mut At<T>) -> Result<(), AtError> {
        if self.list_all {
            self.list_all = false;
            self.to_read.clear();
            match at.command("AT+CMGL=0", LONG).await {
                Ok(lines) => {
                    for (index, pdu) in listed(&lines) {
                        self.received(&pdu).await;
                        delete(at, index).await?;
                    }
                }
                Err(e @ (AtError::Io(_) | AtError::Timeout)) => return Err(e),
                Err(_) => {}
            }
            if let Ok(lines) = at.command("AT+CPMS?", MEDIUM).await {
                let before = self.full;
                self.storage(&lines);
                if before != self.full {
                    self.publish().await;
                }
            }
        }
        while let Some((mem, index)) = self.to_read.pop_front() {
            if self.mem.as_deref() != Some(mem.as_str()) {
                // The report names another store: read from it.
                match at.command(&format!("AT+CPMS=\"{mem}\""), MEDIUM).await {
                    Ok(_) => self.mem = Some(mem),
                    Err(e @ (AtError::Io(_) | AtError::Timeout)) => return Err(e),
                    Err(_) => continue,
                }
            }
            match at.command(&format!("AT+CMGR={index}"), MEDIUM).await {
                Ok(lines) => {
                    if let Some(pdu) = lines.iter().skip_while(|l| !l.starts_with("+CMGR:")).nth(1) {
                        let pdu = pdu.clone();
                        self.received(&pdu).await;
                    }
                }
                Err(e @ (AtError::Io(_) | AtError::Timeout)) => return Err(e),
                Err(_) => continue,
            }
            delete(at, index).await?;
        }
        Ok(())
    }

    async fn received(&mut self, hex: &str) {
        match pdu::read(hex) {
            Ok(pdu::Stored::Deliver(d)) => {
                // Of a long message, only its first part is read.
                if d.part.is_some_and(|(_, _, n)| n > 1) {
                    return;
                }
                let _ = self
                    .out
                    .send(Note::Sms(FromModem::Received {
                        from: d.from,
                        numeric: d.numeric,
                        text: d.text,
                    }))
                    .await;
            }
            Ok(pdu::Stored::Submit(_) | pdu::Stored::Other) => {}
            Err(e) => tracing::info!("text messages: a message that cannot be read: {e}"),
        }
    }

    async fn take(&mut self, job: Job) {
        if self.queue.len() >= QUEUE {
            self.finish(
                job,
                Err(format!("{QUEUE} messages are waiting for the modem already")),
            )
            .await;
            return;
        }
        self.queue.push_back(job);
    }

    fn next_expiry(&self) -> Option<Instant> {
        self.queue.iter().map(|j| j.deadline).min()
    }

    async fn expire(&mut self) {
        let now = Instant::now();
        let (late, keep): (Vec<Job>, Vec<Job>) = self.queue.drain(..).partition(|j| j.deadline <= now);
        self.queue = keep.into();
        for j in late {
            let why = match &self.problem {
                Some(p) => format!("the modem could not be used before the deadline: {p}"),
                None if !(registered(self.creg) || registered(self.cereg)) => {
                    "the modem was not registered on a mobile network before the deadline".into()
                }
                None => "its deadline passed before the modem could send it".into(),
            };
            self.finish(j, Err(why)).await;
        }
    }

    /// Tells the module how a message ended; the module reports it.
    async fn finish(&mut self, job: Job, result: Result<String, String>) {
        let _ = self
            .out
            .send(Note::Sms(FromModem::Ended {
                op: job.op,
                flow: job.flow,
                result,
            }))
            .await;
    }

    /// Sends the first message waiting, from the part it is at. A part the
    /// network refuses for a while is tried again within the deadline.
    async fn send_front(&mut self, at: &mut At<T>) -> Result<(), AtError> {
        let Some(mut job) = self.queue.pop_front() else {
            return Ok(());
        };
        while job.done < job.parts.len() {
            let left = job.deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                self.finish(job, Err("its deadline passed while it was being sent".into()))
                    .await;
                return Ok(());
            }
            let part = &job.parts[job.done];
            let wait = left.clamp(Duration::from_secs(5), SUBMIT_WAIT);
            match at.submit(part.length, &part.hex, wait).await {
                Ok(_) => job.done += 1,
                Err(AtError::Refused(e)) => {
                    let pause = RETRIES.get(job.tries).copied();
                    if passing(&e)
                        && let Some(p) = pause
                        && Instant::now() + p < job.deadline
                    {
                        tracing::info!("text messages: {e}; trying again in {} s", p.as_secs());
                        job.tries += 1;
                        job.not_before = Instant::now() + p;
                        self.queue.push_front(job);
                        return Ok(());
                    }
                    self.finish(job, Err(refusal(&e))).await;
                    return Ok(());
                }
                Err(AtError::Timeout) => {
                    self.finish(
                        job,
                        Err("the modem did not say whether the mobile network took the message".into()),
                    )
                    .await;
                    return Err(AtError::Timeout);
                }
                Err(e) => {
                    // The rest goes after the port is open again, within the deadline.
                    self.queue.push_front(job);
                    return Err(e);
                }
            }
        }
        let parts = match job.parts.len() {
            1 => "1 part".to_owned(),
            n => format!("{n} parts"),
        };
        let mut evidence = format!("The hub's modem gave the text message to the mobile network ({parts}).");
        if job.ring {
            match self.ring(at, &job.number).await? {
                true => evidence.push_str(&format!(" It rings the number for {} seconds.", RING.as_secs())),
                false => evidence.push_str(" It did not ring the number."),
            }
        }
        self.finish(job, Ok(evidence)).await;
        Ok(())
    }

    /// Rings a number for `RING`, with no sound: a voice call that is hung
    /// up by itself. At most `CALLS_PER_HOUR`.
    async fn ring(&mut self, at: &mut At<T>, number: &str) -> Result<bool, AtError> {
        let now = Instant::now();
        while self
            .calls
            .front()
            .is_some_and(|t| now.duration_since(*t) > Duration::from_secs(3600))
        {
            self.calls.pop_front();
        }
        if self.calls.len() >= CALLS_PER_HOUR || self.hangup_at.is_some() {
            return Ok(false);
        }
        match at.command(&format!("ATD{number};"), LONG).await {
            Ok(_) => {
                self.calls.push_back(now);
                self.hangup_at = Some(Instant::now() + RING);
                Ok(true)
            }
            Err(e @ (AtError::Io(_) | AtError::Timeout)) => Err(e),
            Err(e) => {
                tracing::info!("text messages: the call did not start: {e}");
                Ok(false)
            }
        }
    }
}

async fn delete<T: AsyncRead + AsyncWrite + Unpin>(at: &mut At<T>, index: u32) -> Result<(), AtError> {
    match at.command(&format!("AT+CMGD={index}"), MEDIUM).await {
        Err(e @ (AtError::Io(_) | AtError::Timeout)) => Err(e),
        _ => Ok(()),
    }
}

async fn query_registration<T: AsyncRead + AsyncWrite + Unpin>(
    at: &mut At<T>,
    cmd: &str,
    prefix: &str,
) -> Result<Option<u8>, AtError> {
    match at.command(cmd, SHORT).await {
        Ok(lines) => Ok(lines
            .iter()
            .find_map(|l| l.strip_prefix(prefix))
            .and_then(|r| registration(r, true))),
        Err(e @ (AtError::Io(_) | AtError::Timeout)) => Err(e),
        Err(_) => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[test]
    fn broken_lines_end_nothing() {
        let seeds = ["\"SM\",3", " 0,1", "1", "+CMGL: 1,1,,24", "0791€"];
        crate::broken_tests::broken::text("modem's line", &seeds, 40_000, |t| {
            registered(registration(t, true).or(registration(t, false)));
            new_message(t);
            listed(&["+CMGL: 1,1,,24".into(), t.to_owned(), t.to_owned()]);
            refusal(t);
            passing(t);
        });
    }

    #[test]
    fn parsing() {
        assert_eq!(registration(" 0,1", true), Some(1));
        assert_eq!(registration(" 5", false), Some(5));
        assert!(registered(Some(5)) && !registered(Some(2)) && !registered(None));
        assert_eq!(new_message(" \"SM\",3"), Some(("SM".into(), 3)));
        let l: Vec<String> = ["+CMGL: 1,0,,23", "07AB", "+CMGL: 4,0,,23", "07CD"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        assert_eq!(listed(&l), [(1, "07AB".to_owned()), (4, "07CD".to_owned())]);
        assert!(refusal("+CMS ERROR: 50").contains("no text messages"));
        assert!(passing("+CMS ERROR: 332") && !passing("+CMS ERROR: 1"));
    }

    /// The task on an in-process modem, time paused: a message sent, a
    /// call rung and hung up 20 s later, a part refused for a while and
    /// sent again.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn sends_rings_and_tries_again() {
        let (ours, theirs) = tokio::io::duplex(4096);
        let (notifier, _requests, _runner) = homesm_modkit::start(crate::info());
        let (out, mut notes) = mpsc::channel(32);
        let mut task: Task<tokio::io::DuplexStream> = Task {
            cfg: Config {
                port: None,
                sys: PathBuf::new(),
                dev: PathBuf::new(),
                pin: None,
            },
            notifier,
            out,
            queue: VecDeque::new(),
            to_read: VecDeque::new(),
            list_all: false,
            status: None,
            problem: None,
            model: None,
            creg: Some(1),
            cereg: None,
            operator: None,
            mem: Some("SM".into()),
            full: None,
            pin_refused: false,
            fitted: None,
            calls: VecDeque::new(),
            hangup_at: None,
            _io: std::marker::PhantomData,
        };
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            let (r, mut w) = tokio::io::split(theirs);
            let mut r = BufReader::new(r);
            let mut cmgs = 0;
            loop {
                let mut line = Vec::new();
                if r.read_until(b'\r', &mut line).await.unwrap() == 0 {
                    return;
                }
                let text = String::from_utf8_lossy(&line)
                    .trim_matches(['\r', '\n'])
                    .to_owned();
                log.lock().unwrap().push(text.clone());
                if text.starts_with("AT+CMGS=") {
                    w.write_all(b"\r\n> ").await.unwrap();
                    let mut pdu = Vec::new();
                    r.read_until(0x1A, &mut pdu).await.unwrap();
                    cmgs += 1;
                    if cmgs == 2 {
                        w.write_all(b"\r\n+CMS ERROR: 332\r\n").await.unwrap();
                    } else {
                        w.write_all(format!("\r\n+CMGS: {cmgs}\r\n\r\nOK\r\n").as_bytes())
                            .await
                            .unwrap();
                    }
                } else {
                    w.write_all(b"\r\nOK\r\n").await.unwrap();
                }
            }
        });
        let mut at = At::new(ours);
        let parts = pdu::submit("+447700900123", "Dim v kuhinji", 1, pdu::VALIDITY_24H).unwrap();
        let job = |ring| Job {
            op: None,
            flow: Some("f".into()),
            number: "+447700900123".into(),
            parts: parts.clone(),
            deadline: Instant::now() + Duration::from_secs(60),
            ring,
            done: 0,
            tries: 0,
            not_before: Instant::now(),
        };
        task.take(job(true)).await;
        task.send_front(&mut at).await.unwrap();
        assert!(matches!(
            notes.recv().await,
            Some(Note::Sms(FromModem::Ended { result: Ok(_), .. }))
        ));
        assert!(seen.lock().unwrap().iter().any(|l| l == "ATD+447700900123;"));
        let hang = task.hangup_at.unwrap();
        assert_eq!(hang.duration_since(Instant::now()).as_secs(), RING.as_secs());
        // The second message: refused for a while (332), queued again 5 s on.
        task.take(job(false)).await;
        task.send_front(&mut at).await.unwrap();
        let j = task.queue.front().unwrap();
        assert_eq!((j.tries, j.done), (1, 0));
        assert!(j.not_before > Instant::now() + Duration::from_secs(4));
        tokio::time::sleep(Duration::from_secs(5)).await;
        task.send_front(&mut at).await.unwrap();
        assert!(task.queue.is_empty());
        assert!(matches!(
            notes.recv().await,
            Some(Note::Sms(FromModem::Ended { result: Ok(_), .. }))
        ));
    }
}
