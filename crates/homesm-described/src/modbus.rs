//! Modbus TCP devices, with a small client of our own: reading coils,
//! discrete inputs, holding and input registers (function codes 1, 2, 3,
//! 4) and writing a coil, a register or several registers (5, 6, 16).
//! Values next to each other with the same interval are read together;
//! one connection per device stays open.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use homesm_base::Data;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::Instant;

use crate::convert;
use crate::desc::{CommandBinding, ModbusWrite, RegType, Sink, Source, Table, WordOrder, WriteTable};
use crate::device::{Ack, Ctx, Instance, next_due};
use crate::limits;

// ---------------------------------------------------------------- encoding

pub const READ_COILS: u8 = 1;
pub const READ_DISCRETE_INPUTS: u8 = 2;
pub const READ_HOLDING: u8 = 3;
pub const READ_INPUT: u8 = 4;
pub const WRITE_COIL: u8 = 5;
pub const WRITE_REGISTER: u8 = 6;
pub const WRITE_REGISTERS: u8 = 16;

pub fn read_code(table: Table) -> u8 {
    match table {
        Table::Coil => READ_COILS,
        Table::DiscreteInput => READ_DISCRETE_INPUTS,
        Table::HoldingRegister => READ_HOLDING,
        Table::InputRegister => READ_INPUT,
    }
}

/// A request's PDU for function codes 1 to 4.
pub fn read_request(code: u8, address: u16, count: u16) -> Vec<u8> {
    let [ah, al] = address.to_be_bytes();
    let [ch, cl] = count.to_be_bytes();
    vec![code, ah, al, ch, cl]
}

/// A PDU for function code 5 (`value` 0xFF00 or 0) or 6.
pub fn write_single(code: u8, address: u16, value: u16) -> Vec<u8> {
    let [ah, al] = address.to_be_bytes();
    let [vh, vl] = value.to_be_bytes();
    vec![code, ah, al, vh, vl]
}

/// A PDU for function code 16.
pub fn write_multiple(address: u16, registers: &[u16]) -> Vec<u8> {
    let mut pdu = Vec::with_capacity(6 + registers.len() * 2);
    pdu.push(WRITE_REGISTERS);
    pdu.extend_from_slice(&address.to_be_bytes());
    pdu.extend_from_slice(&(registers.len() as u16).to_be_bytes());
    pdu.push((registers.len() * 2) as u8);
    for r in registers {
        pdu.extend_from_slice(&r.to_be_bytes());
    }
    pdu
}

/// The MBAP header and the PDU, as sent over TCP.
pub fn frame(transaction: u16, unit: u8, pdu: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(7 + pdu.len());
    f.extend_from_slice(&transaction.to_be_bytes());
    f.extend_from_slice(&[0, 0]);
    f.extend_from_slice(&((pdu.len() + 1) as u16).to_be_bytes());
    f.push(unit);
    f.extend_from_slice(pdu);
    f
}

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The device answered with an exception code.
    Exception(u8),
    /// The connection failed, or the answer did not make sense.
    Link(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Exception(code) => {
                let what = match code {
                    1 => "it does not support this function",
                    2 => "the register does not exist (illegal data address)",
                    3 => "the value is not allowed (illegal data value)",
                    4 => "the device failed",
                    5 | 6 => "the device is busy",
                    10 => "the gateway has no path to the device",
                    11 => "the device behind the gateway did not answer; check the Modbus address",
                    _ => "an unknown exception",
                };
                write!(f, "the device refused: {what} (exception {code})")
            }
            Error::Link(e) => f.write_str(e),
        }
    }
}

/// Checks an answer's PDU against the request's function code.
pub fn check_answer(code: u8, pdu: &[u8]) -> Result<&[u8], Error> {
    match pdu.first() {
        Some(c) if *c == code => Ok(&pdu[1..]),
        Some(c) if *c == code | 0x80 => Err(Error::Exception(pdu.get(1).copied().unwrap_or(0))),
        _ => Err(Error::Link(
            "the device's answer does not match the request".into(),
        )),
    }
}

/// The data of a read answer: registers as words, or coils as bits.
pub fn read_answer(code: u8, count: u16, pdu: &[u8]) -> Result<Vec<u16>, Error> {
    let data = check_answer(code, pdu)?;
    let bits = matches!(code, READ_COILS | READ_DISCRETE_INPUTS);
    let expect = if bits {
        (count as usize).div_ceil(8)
    } else {
        count as usize * 2
    };
    if data.first().map(|n| *n as usize) != Some(expect) || data.len() != expect + 1 {
        return Err(Error::Link("the device's answer has the wrong length".into()));
    }
    let bytes = &data[1..];
    Ok(if bits {
        (0..count as usize)
            .map(|i| u16::from((bytes[i / 8] >> (i % 8)) & 1))
            .collect()
    } else {
        bytes
            .chunks(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect()
    })
}

fn ordered(regs: &[u16], order: WordOrder) -> Vec<u16> {
    let mut v = regs.to_vec();
    if order == WordOrder::Little {
        v.reverse();
    }
    v
}

/// A value from its registers (most significant word first, unless the
/// word order is little).
pub fn decode(regs: &[u16], ty: RegType, order: WordOrder) -> Option<Value> {
    let n = ty.registers() as usize;
    if regs.len() < n {
        return None;
    }
    let w = ordered(&regs[..n], order);
    let wide = |w: &[u16]| w.iter().fold(0u64, |acc, x| (acc << 16) | u64::from(*x));
    Some(match ty {
        RegType::Bool => Value::Bool(w[0] != 0),
        RegType::U16 => Value::from(w[0]),
        RegType::I16 => Value::from(w[0] as i16),
        RegType::U32 => Value::from(wide(&w) as u32),
        RegType::I32 => Value::from(wide(&w) as u32 as i32),
        RegType::F32 => {
            let f = f32::from_bits(wide(&w) as u32);
            if !f.is_finite() {
                return None;
            }
            // Through its shortest text, so that 230.1 stays 230.1.
            convert::num(f.to_string().parse::<f64>().ok()?)
        }
        RegType::U64 => Value::from(wide(&w)),
        RegType::F64 => {
            let f = f64::from_bits(wide(&w));
            if !f.is_finite() {
                return None;
            }
            convert::num(f)
        }
    })
}

/// A value as registers, checked against the type's range.
pub fn encode(v: &Value, ty: RegType, order: WordOrder) -> Result<Vec<u16>, String> {
    let n = match v {
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => n.as_f64().ok_or("not a number")?,
        Value::String(s) => s
            .trim()
            .parse::<f64>()
            .map_err(|_| format!("{s} is not a number"))?,
        _ => return Err(format!("{v} cannot be written to a register")),
    };
    let whole = |lo: f64, hi: f64| -> Result<f64, String> {
        if n.fract() != 0.0 || n < lo || n > hi {
            return Err(format!("{n} does not fit a {ty:?} register"));
        }
        Ok(n)
    };
    let words: Vec<u16> = match ty {
        RegType::Bool => vec![u16::from(n != 0.0)],
        RegType::U16 => vec![whole(0.0, 65535.0)? as u16],
        RegType::I16 => vec![whole(-32768.0, 32767.0)? as i16 as u16],
        RegType::U32 => split32(whole(0.0, 4_294_967_295.0)? as u32),
        RegType::I32 => split32(whole(-2_147_483_648.0, 2_147_483_647.0)? as i32 as u32),
        RegType::F32 => {
            if !n.is_finite() || n.abs() > f64::from(f32::MAX) {
                return Err(format!("{n} does not fit a 32-bit float"));
            }
            split32((n as f32).to_bits())
        }
        RegType::U64 | RegType::F64 => return Err("64-bit values are not written".into()),
    };
    Ok(ordered(&words, order))
}

fn split32(x: u32) -> Vec<u16> {
    vec![(x >> 16) as u16, x as u16]
}

// ---------------------------------------------------------------- client

/// One device's connection: requests one at a time, answers matched by
/// transaction id.
pub struct Client {
    host: String,
    port: u16,
    unit: u8,
    /// The description came from the marketplace: the device is never
    /// reached at this machine's own addresses ([`crate::guard`]).
    guarded: bool,
    stream: Option<TcpStream>,
    transaction: u16,
}

impl Client {
    pub fn new(host: String, port: u16, unit: u8, guarded: bool) -> Client {
        Client {
            host,
            port,
            unit,
            guarded,
            stream: None,
            transaction: 0,
        }
    }

    /// Where it is, as a sentence names it: never its first word, so a host
    /// name is never given a capital letter.
    fn place(&self) -> String {
        format!("the device at {}:{} (unit {})", self.host, self.port, self.unit)
    }

    /// Sends a PDU and returns the answer's PDU.
    pub async fn ask(&mut self, pdu: &[u8]) -> Result<Vec<u8>, Error> {
        self.transaction = self.transaction.wrapping_add(1);
        let tid = self.transaction;
        let req = frame(tid, self.unit, pdu);
        let place = self.place();
        let result = tokio::time::timeout(limits::MODBUS_TIMEOUT, async {
            if self.stream.is_none() {
                let s = if self.guarded {
                    let addresses =
                        crate::guard::resolve(&self.host, self.port, crate::guard::Check::NotThisMachine)
                            .await
                            .map_err(Error::Link)?;
                    TcpStream::connect(addresses.as_slice()).await
                } else {
                    TcpStream::connect((self.host.as_str(), self.port)).await
                }
                .map_err(|e| {
                    tracing::debug!("{place}: {e}");
                    Error::Link(format!("could not connect to {place}"))
                })?;
                let _ = s.set_nodelay(true);
                self.stream = Some(s);
            }
            let Some(s) = self.stream.as_mut() else {
                return Err(Error::Link("no connection".into()));
            };
            // The system's own words go to the log only.
            let io = |e: std::io::Error| {
                tracing::debug!("{place}: {e}");
                Error::Link(format!("{place} closed the connection"))
            };
            s.write_all(&req).await.map_err(io)?;
            loop {
                let mut head = [0u8; 7];
                s.read_exact(&mut head).await.map_err(io)?;
                let len = u16::from_be_bytes([head[4], head[5]]) as usize;
                if !(2..=254).contains(&len) || head[2..4] != [0, 0] {
                    return Err(Error::Link(format!("{place} does not speak Modbus TCP")));
                }
                let mut pdu = vec![0u8; len - 1];
                s.read_exact(&mut pdu).await.map_err(io)?;
                // An answer to an earlier request that timed out is skipped.
                if u16::from_be_bytes([head[0], head[1]]) == tid {
                    return Ok(pdu);
                }
            }
        })
        .await;
        match result {
            Ok(Ok(pdu)) => Ok(pdu),
            Ok(Err(e)) => {
                self.stream = None;
                Err(e)
            }
            Err(_) => {
                self.stream = None;
                Err(Error::Link(format!("{place} did not answer within 3 s")))
            }
        }
    }

    pub async fn read(&mut self, table: Table, address: u16, count: u16) -> Result<Vec<u16>, Error> {
        let code = read_code(table);
        let pdu = self.ask(&read_request(code, address, count)).await?;
        read_answer(code, count, &pdu)
    }

    pub async fn write(&mut self, pdu: Vec<u8>) -> Result<(), Error> {
        let code = pdu[0];
        let answer = self.ask(&pdu).await?;
        let data = check_answer(code, &answer)?;
        // 5 and 6 echo the request; 16 answers its address and count.
        if data.len() < 4 || data[..4] != pdu[1..5] {
            return Err(Error::Link("the device's answer does not match the write".into()));
        }
        Ok(())
    }
}

/// The request that writes a command's value: a coil (5), one register (6)
/// or several (16).
pub fn write_pdu(w: &ModbusWrite, value: &Value, order: WordOrder) -> Result<Vec<u8>, String> {
    Ok(match w.table {
        WriteTable::Coil => {
            let on = match value {
                Value::Bool(b) => *b,
                v => v
                    .as_f64()
                    .map(|n| n != 0.0)
                    .ok_or_else(|| format!("{v} is not on or off"))?,
            };
            write_single(WRITE_COIL, w.address, if on { 0xFF00 } else { 0 })
        }
        WriteTable::HoldingRegister => {
            let regs = encode(value, w.ty, order)?;
            if regs.len() == 1 {
                write_single(WRITE_REGISTER, w.address, regs[0])
            } else {
                write_multiple(w.address, &regs)
            }
        }
    })
}

/// Where a Modbus device is: host, port and unit, from the description and
/// its settings.
pub fn place(inst: &Instance) -> Result<(String, u16, u8, WordOrder), String> {
    let m = inst
        .model
        .desc
        .connection
        .as_ref()
        .and_then(|c| c.modbus.as_ref())
        .ok_or("the description has no Modbus connection")?;
    let host = inst.fill(m.host.as_deref().ok_or("the description names no host")?)?;
    if !convert::valid_host(&host) {
        return Err(format!("{host} is not a host name or an address"));
    }
    let (host, port_in_host) = convert::host_port(&host, 502).ok_or("the host has no valid port")?;
    let port = match &m.port {
        Some(p) => u16::try_from(inst.number(p)?).map_err(|_| "the port must be 1 to 65535".to_string())?,
        None => port_in_host,
    };
    let unit = u8::try_from(inst.number(&m.unit)?)
        .ok()
        .filter(|u| *u <= 247)
        .ok_or("the Modbus address must be 0 to 247")?;
    Ok((host, port, unit, m.word_order.unwrap_or_default()))
}

// ---------------------------------------------------------------- driver

/// Values read in one request.
#[derive(Debug, Clone)]
struct Group {
    table: Table,
    start: u16,
    count: u16,
    /// Value index and its first register.
    members: Vec<(usize, u16, RegType)>,
    every: Duration,
    due: Instant,
}

/// Groups values with the same table and interval whose registers lie
/// close together: at most 8 unused registers between them, 64 in all.
fn groups(inst: &Instance, now: Instant) -> Vec<Group> {
    let mut reads: Vec<(Table, Duration, u16, RegType, usize)> = inst
        .model
        .values
        .iter()
        .enumerate()
        .filter_map(|(i, b)| match &b.source {
            Source::Modbus {
                table,
                address,
                ty,
                every,
            } => Some((*table, *every, *address, *ty, i)),
            _ => None,
        })
        .collect();
    reads.sort_by_key(|r| (r.0, r.1, r.2));
    let mut out: Vec<Group> = Vec::new();
    for (table, every, address, ty, idx) in reads {
        let size = if table.is_bits() { 1 } else { ty.registers() };
        if let Some(g) = out.last_mut()
            && g.table == table
            && g.every == every
            && u32::from(address) <= u32::from(g.start) + u32::from(g.count) + limits::MODBUS_GAP
            && u32::from(address) + u32::from(size) - u32::from(g.start) <= u32::from(limits::MODBUS_SPAN)
        {
            let span = u32::from(address) + u32::from(size) - u32::from(g.start);
            g.count = g.count.max(span as u16);
            g.members.push((idx, address, ty));
            continue;
        }
        out.push(Group {
            table,
            start: address,
            count: size,
            members: vec![(idx, address, ty)],
            every,
            due: now,
        });
    }
    out
}

pub struct ModbusDriver {
    client: Client,
    order: WordOrder,
    groups: Vec<Group>,
    failures: u32,
}

impl ModbusDriver {
    pub fn new(inst: &Instance) -> Result<ModbusDriver, String> {
        let (host, port, unit, order) = place(inst)?;
        Ok(ModbusDriver {
            client: Client::new(host, port, unit, inst.model.guarded),
            order,
            groups: groups(inst, Instant::now()),
            failures: 0,
        })
    }

    pub fn next_due(&self) -> Option<Instant> {
        self.groups.iter().map(|g| g.due).min()
    }

    pub async fn poll_due(&mut self, ctx: &mut Ctx, now: Instant) {
        let mut i = 0;
        while i < self.groups.len() {
            if self.groups[i].due <= now {
                self.read_group(ctx, i).await;
            }
            i += 1;
        }
    }

    async fn read_group(&mut self, ctx: &mut Ctx, i: usize) {
        let g = self.groups[i].clone();
        let result = self.client.read(g.table, g.start, g.count).await;
        let ok = !matches!(result, Err(Error::Link(_)));
        match result {
            Ok(words) => {
                for (idx, address, ty) in &g.members {
                    let at = usize::from(address - g.start);
                    let width = if g.table.is_bits() {
                        1
                    } else {
                        ty.registers() as usize
                    };
                    let value = words.get(at..at + width).and_then(|regs| {
                        if g.table.is_bits() {
                            Some(Value::Bool(regs[0] != 0))
                        } else {
                            decode(regs, *ty, self.order)
                        }
                    });
                    if let Some(v) = value {
                        ctx.read(*idx, &v);
                    }
                }
            }
            Err(Error::Exception(2)) if g.members.len() > 1 => {
                // The device does not allow reading across unused
                // registers: read these values one by one from now on.
                tracing::info!("{}: reading registers one value at a time", ctx.id());
                let singles: Vec<Group> = g
                    .members
                    .iter()
                    .map(|(idx, address, ty)| Group {
                        table: g.table,
                        start: *address,
                        count: if g.table.is_bits() { 1 } else { ty.registers() },
                        members: vec![(*idx, *address, *ty)],
                        every: g.every,
                        due: Instant::now(),
                    })
                    .collect();
                self.groups.splice(i..=i, singles);
                return;
            }
            Err(e) => {
                if ok {
                    tracing::warn!("{}: register {}: {e}", ctx.id(), g.start);
                } else if self.failures == 1 {
                    tracing::warn!("{} cannot be reached: {e}", ctx.id());
                }
            }
        }
        if ok {
            if self.failures >= 2 {
                // Back: everything is read again at once.
                let now = Instant::now();
                for g in self.groups.iter_mut() {
                    g.due = now;
                }
            }
            self.failures = 0;
            ctx.set_online(true);
        } else {
            self.failures += 1;
            if self.failures >= 2 {
                ctx.set_online(false);
            }
        }
        let now = Instant::now();
        let g = &mut self.groups[i];
        g.due = next_due(g.due, g.every, now, ok, self.failures);
    }

    pub async fn send(
        &mut self,
        ctx: &mut Ctx,
        cmd: &CommandBinding,
        args: &BTreeMap<String, Data>,
    ) -> Result<Ack, String> {
        let Sink::Modbus(w) = &cmd.sink else {
            return Err("not a Modbus command".into());
        };
        let value =
            convert::render(&w.value, args, &cmd.def.args)?.ok_or("the command needs its argument")?;
        let pdu = write_pdu(w, &value, self.order)?;
        match self.client.write(pdu).await {
            Ok(()) => {
                self.failures = 0;
                ctx.set_online(true);
                Ok(Ack::Device(format!(
                    "the device acknowledged the write to {}",
                    w.address
                )))
            }
            Err(e) => Err(e.to_string()),
        }
    }

    /// Reads the given values again, now.
    pub async fn refresh(&mut self, ctx: &mut Ctx, values: &[usize]) {
        let wanted: Vec<usize> = (0..self.groups.len())
            .filter(|g| self.groups[*g].members.iter().any(|m| values.contains(&m.0)))
            .collect();
        for g in wanted {
            if g < self.groups.len() {
                self.read_group(ctx, g).await;
            }
        }
    }
}

/// Tries a device before it is added: reads the first of its values.
pub async fn probe(inst: &Instance) -> Result<(), String> {
    let (host, port, unit, order) = place(inst)?;
    let mut client = Client::new(host, port, unit, inst.model.guarded);
    let Some((idx, table, address, ty)) =
        inst.model
            .values
            .iter()
            .enumerate()
            .find_map(|(i, b)| match &b.source {
                Source::Modbus {
                    table, address, ty, ..
                } => Some((i, *table, *address, *ty)),
                _ => None,
            })
    else {
        return Ok(());
    };
    let count = if table.is_bits() { 1 } else { ty.registers() };
    let words = client
        .read(table, address, count)
        .await
        .map_err(|e| e.to_string())?;
    let b = &inst.model.values[idx];
    let raw = if table.is_bits() {
        words.first().map(|w| Value::Bool(*w != 0))
    } else {
        decode(&words, ty, order)
    };
    match raw.and_then(|r| convert::to_catalogue(&r, &b.transform, b.def)) {
        Some(_) => Ok(()),
        None => Err(format!(
            "the device answered, but register {address} does not hold a {} as a {} does",
            b.value,
            inst.model.label()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// No sentence begins with a host name, and the system's own words go
    /// to the log only.
    #[tokio::test(flavor = "current_thread")]
    async fn a_modbus_device_is_named_as_the_device_at_its_address() {
        // A port nobody listens on, held bound and not listening until the test ends.
        let closed = tokio::net::TcpSocket::new_v4().unwrap();
        closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let port = closed.local_addr().unwrap().port();
        let mut c = Client::new("127.0.0.1".into(), port, 1, false);
        let e = c
            .read(Table::HoldingRegister, 0, 1)
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            e,
            format!("could not connect to the device at 127.0.0.1:{port} (unit 1)")
        );
        // A device that takes the connection and closes it.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((s, _)) = listener.accept().await {
                drop(s);
            }
        });
        let mut c = Client::new("127.0.0.1".into(), port, 1, false);
        let e = c
            .read(Table::HoldingRegister, 0, 1)
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            e,
            format!("the device at 127.0.0.1:{port} (unit 1) closed the connection")
        );
    }

    #[test]
    fn frames_and_requests() {
        let pdu = read_request(READ_INPUT, 0x0156, 2);
        assert_eq!(pdu, vec![4, 0x01, 0x56, 0, 2]);
        assert_eq!(frame(7, 1, &pdu), vec![0, 7, 0, 0, 0, 6, 1, 4, 0x01, 0x56, 0, 2]);
        assert_eq!(write_single(WRITE_COIL, 3, 0xFF00), vec![5, 0, 3, 0xFF, 0]);
        assert_eq!(
            write_single(WRITE_REGISTER, 0x10, 0x1234),
            vec![6, 0, 0x10, 0x12, 0x34]
        );
        assert_eq!(
            write_multiple(0x20, &[0x4366, 0x1999]),
            vec![16, 0, 0x20, 0, 2, 4, 0x43, 0x66, 0x19, 0x99]
        );
    }

    #[test]
    fn answers() {
        assert_eq!(
            read_answer(READ_HOLDING, 2, &[3, 4, 0x43, 0x66, 0x19, 0x9a]).unwrap(),
            vec![0x4366, 0x199a]
        );
        assert_eq!(
            read_answer(READ_COILS, 10, &[1, 2, 0b1000_0101, 0b10]).unwrap(),
            vec![1, 0, 1, 0, 0, 0, 0, 1, 0, 1]
        );
        assert_eq!(read_answer(READ_INPUT, 2, &[0x84, 2]), Err(Error::Exception(2)));
        assert!(matches!(
            read_answer(READ_INPUT, 2, &[4, 3, 1, 2, 3]),
            Err(Error::Link(_))
        ));
        assert!(matches!(
            read_answer(READ_INPUT, 1, &[3, 2, 0, 0]),
            Err(Error::Link(_))
        ));
        assert!(Error::Exception(11).to_string().contains("Modbus address"));
    }

    #[test]
    fn values_and_word_order() {
        let big = WordOrder::Big;
        let little = WordOrder::Little;
        // 230.1 as an IEEE 754 float is 0x4366199A.
        assert_eq!(decode(&[0x4366, 0x199A], RegType::F32, big), Some(json!(230.1)));
        assert_eq!(
            decode(&[0x199A, 0x4366], RegType::F32, little),
            Some(json!(230.1))
        );
        assert_eq!(decode(&[0xFFFF], RegType::I16, big), Some(json!(-1)));
        assert_eq!(decode(&[0xFFFF], RegType::U16, big), Some(json!(65535)));
        assert_eq!(decode(&[0x0001, 0x0000], RegType::U32, big), Some(json!(65536)));
        assert_eq!(decode(&[0xFFFF, 0xFFFE], RegType::I32, big), Some(json!(-2)));
        assert_eq!(decode(&[0, 0, 0, 5], RegType::U64, big), Some(json!(5)));
        assert_eq!(decode(&[0x4059, 0, 0, 0], RegType::F64, big), Some(json!(100)));
        assert_eq!(decode(&[0x7FC0, 0], RegType::F32, big), None, "NaN is no reading");
        assert_eq!(decode(&[1], RegType::F32, big), None, "too few registers");
        assert_eq!(decode(&[2], RegType::Bool, big), Some(json!(true)));

        assert_eq!(
            encode(&json!(230.1), RegType::F32, big).unwrap(),
            vec![0x4366, 0x199A]
        );
        assert_eq!(
            encode(&json!(230.1), RegType::F32, little).unwrap(),
            vec![0x199A, 0x4366]
        );
        assert_eq!(
            encode(&json!(-2), RegType::I32, big).unwrap(),
            vec![0xFFFF, 0xFFFE]
        );
        assert_eq!(encode(&json!(-1), RegType::I16, big).unwrap(), vec![0xFFFF]);
        assert_eq!(encode(&json!(true), RegType::U16, big).unwrap(), vec![1]);
        assert!(encode(&json!(70000), RegType::U16, big).is_err());
        assert!(encode(&json!(1.5), RegType::U16, big).is_err());
        assert!(encode(&json!(-1), RegType::U32, big).is_err());
        assert!(encode(&json!(1), RegType::U64, big).is_err());
    }
}
