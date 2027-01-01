//! Serial ports: opened raw at the speed and framing the caller gives
//! ([`Settings`]), without becoming the controlling terminal, without flow
//! control and without a hang-up on close, and read and written through
//! Tokio's reactor with no thread of their own (`tokio::net::unix::pipe`,
//! which takes any descriptor the kernel can poll, a terminal included).
//! The hub module's LTE modem (115,200 baud, 8N1) and the P1 reader's
//! cable to a smart meter (115,200 baud 8N1, or 9,600 baud 7E1) use it.
//!
//! [`ports`] lists the serial ports a person may pick: the stable names
//! under `/dev/serial/by-id`, then any `ttyUSB` and `ttyACM` they do not
//! name, each with its USB vendor and product where the kernel tells them.
//!
//! A port a person picks may be another program's: a Zigbee or Z-Wave
//! stick that a module holds. [`held`] says whether a process of this
//! machine holds a port open, and [`open_exclusive`] opens a port only when
//! none does, and holds it with an exclusive lock (`flock`) that programs
//! which lock their ports respect, and it itself: a port it holds is not
//! opened a second time.
//!
//! Serial ports are opened on Unix only; elsewhere [`open`] says so.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

/// A parity bit: none, even or odd.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parity {
    None,
    Even,
    Odd,
}

/// How a port is driven: its speed in baud and its framing (data bits,
/// parity, stop bits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub baud: u32,
    /// 7 or 8.
    pub data_bits: u8,
    pub parity: Parity,
    /// 1 or 2.
    pub stop_bits: u8,
}

impl Settings {
    pub const fn new(baud: u32, data_bits: u8, parity: Parity, stop_bits: u8) -> Settings {
        Settings {
            baud,
            data_bits,
            parity,
            stop_bits,
        }
    }

    /// 115,200 baud, 8 data bits, no parity, 1 stop bit: the LTE modem, and
    /// smart meters of DSMR 4 and 5 and Belgium's e-MUCS.
    pub const B115200_8N1: Settings = Settings::new(115_200, 8, Parity::None, 1);
    /// 9,600 baud, 7 data bits, even parity, 1 stop bit: smart meters of
    /// DSMR 2.2 and 3.
    pub const B9600_7E1: Settings = Settings::new(9_600, 7, Parity::Even, 1);

    /// The framing as people write it: `8N1`, `7E1`.
    pub fn framing(&self) -> String {
        let p = match self.parity {
            Parity::None => 'N',
            Parity::Even => 'E',
            Parity::Odd => 'O',
        };
        format!("{}{p}{}", self.data_bits, self.stop_bits)
    }

    /// The settings from a framing as people write it (`8N1`, `7E1`) and a
    /// speed; none for a framing this crate does not drive.
    pub fn parse(baud: u32, framing: &str) -> Option<Settings> {
        let b = framing.as_bytes();
        if b.len() != 3 {
            return None;
        }
        let data_bits = match b[0] {
            b'7' => 7,
            b'8' => 8,
            _ => return None,
        };
        let parity = match b[1].to_ascii_uppercase() {
            b'N' => Parity::None,
            b'E' => Parity::Even,
            b'O' => Parity::Odd,
            _ => return None,
        };
        let stop_bits = match b[2] {
            b'1' => 1,
            b'2' => 2,
            _ => return None,
        };
        let s = Settings::new(baud, data_bits, parity, stop_bits);
        s.check().ok().map(|()| s)
    }

    /// Whether this crate can drive the port so.
    pub fn check(&self) -> io::Result<()> {
        let bad = |what: String| Err(io::Error::new(io::ErrorKind::InvalidInput, what));
        if !matches!(self.data_bits, 7 | 8) {
            return bad(format!("{} data bits: only 7 or 8", self.data_bits));
        }
        if !matches!(self.stop_bits, 1 | 2) {
            return bad(format!("{} stop bits: only 1 or 2", self.stop_bits));
        }
        if !SPEEDS.contains(&self.baud) {
            return bad(format!(
                "{} baud is not a speed a serial port is set to",
                self.baud
            ));
        }
        Ok(())
    }
}

/// The speeds a port is opened at.
pub const SPEEDS: [u32; 9] = [
    1_200, 2_400, 4_800, 9_600, 19_200, 38_400, 57_600, 115_200, 230_400,
];

/// Why a port cannot be opened, in plain words, for a port that is not the
/// hub's own modem (the hub module says its own).
pub fn explain(path: &Path, e: &io::Error) -> String {
    let p = path.display();
    match e.raw_os_error() {
        Some(16) => format!("another program holds {p} for itself"),
        Some(13) | Some(1) => format!("HomeSM may not open {p}: its user needs the group dialout"),
        Some(2) | Some(19) | Some(6) => format!("{p} is not there: is the cable plugged in?"),
        _ if e.kind() == io::ErrorKind::Unsupported => {
            "serial ports are opened on Linux and other Unix systems only".to_owned()
        }
        _ => format!("{p} cannot be opened: {e}"),
    }
}

/// The devices under `/dev` that the processes of this machine hold open,
/// as `proc` (`/proc`) shows them: each process's `fd` folder, a link per
/// descriptor to what it holds. This program's own descriptors are among
/// them, and those of every process whose descriptors it may read: all of
/// them for root, its own user's otherwise.
pub fn held_in(proc: &Path) -> HashSet<PathBuf> {
    let mut out = HashSet::new();
    let Ok(dir) = std::fs::read_dir(proc) else {
        return out;
    };
    for e in dir.flatten() {
        let name = e.file_name();
        if !name
            .to_str()
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        let Ok(fds) = std::fs::read_dir(e.path().join("fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            if let Ok(target) = std::fs::read_link(fd.path())
                && target.starts_with("/dev")
            {
                out.insert(target);
            }
        }
    }
    out
}

/// The device a port's name is, its links followed (a stable name under
/// `/dev/serial/by-id` is the `ttyUSB` it links to); the name itself when it
/// is not there.
pub fn device(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Whether a process of this machine, this one included, holds the port
/// open, by any of its names ([`held_in`] of `/proc`).
pub fn held(path: &Path) -> bool {
    held_in(Path::new("/proc")).contains(&device(path))
}

/// The error of a port another program holds: `EBUSY`, which [`explain`]
/// words.
fn busy() -> io::Error {
    io::Error::from_raw_os_error(16)
}

#[cfg(unix)]
pub use unix::{Serial, configure, open, open_exclusive};

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use nix::errno::Errno;
    use nix::fcntl::{Flock, FlockArg, OFlag};
    use nix::sys::termios::{
        self, BaudRate, ControlFlags, FlushArg, InputFlags, SetArg, SpecialCharacterIndices, Termios,
    };
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
    use tokio::net::unix::pipe;

    use super::{Parity, Settings, busy};

    /// The port, read and written without blocking through the reactor:
    /// each half holds its own descriptor of the port; one opened alone, a
    /// third that holds its lock.
    pub struct Serial {
        rx: pipe::Receiver,
        tx: pipe::Sender,
        _lock: Option<Flock<std::fs::File>>,
    }

    fn errno(e: nix::Error) -> std::io::Error {
        std::io::Error::from_raw_os_error(e as i32)
    }

    fn speed(baud: u32) -> std::io::Result<BaudRate> {
        Ok(match baud {
            1_200 => BaudRate::B1200,
            2_400 => BaudRate::B2400,
            4_800 => BaudRate::B4800,
            9_600 => BaudRate::B9600,
            19_200 => BaudRate::B19200,
            38_400 => BaudRate::B38400,
            57_600 => BaudRate::B57600,
            115_200 => BaudRate::B115200,
            230_400 => BaudRate::B230400,
            other => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("{other} baud is not a speed a serial port is set to"),
                ));
            }
        })
    }

    /// Sets a terminal's attributes for `s`: raw, the speed, the framing, no
    /// flow control, no hang-up on close, and a read that returns as soon as
    /// one byte is there. With a parity bit, a byte that fails it is read as
    /// a zero byte (`INPCK` without `IGNPAR` or `PARMRK`), so that what
    /// reads the port sees that it was damaged rather than a byte missing.
    pub fn configure(t: &mut Termios, s: Settings) -> std::io::Result<()> {
        s.check()?;
        termios::cfmakeraw(t);
        termios::cfsetspeed(t, speed(s.baud)?).map_err(errno)?;
        t.control_flags &= !(ControlFlags::CSIZE
            | ControlFlags::PARENB
            | ControlFlags::PARODD
            | ControlFlags::CSTOPB
            | ControlFlags::HUPCL
            | ControlFlags::CRTSCTS);
        t.control_flags |= ControlFlags::CLOCAL | ControlFlags::CREAD;
        t.control_flags |= if s.data_bits == 7 {
            ControlFlags::CS7
        } else {
            ControlFlags::CS8
        };
        t.input_flags &= !(InputFlags::INPCK | InputFlags::IGNPAR | InputFlags::PARMRK | InputFlags::ISTRIP);
        match s.parity {
            Parity::None => {}
            Parity::Even => {
                t.control_flags |= ControlFlags::PARENB;
                t.input_flags |= InputFlags::INPCK;
            }
            Parity::Odd => {
                t.control_flags |= ControlFlags::PARENB | ControlFlags::PARODD;
                t.input_flags |= InputFlags::INPCK;
            }
        }
        if s.stop_bits == 2 {
            t.control_flags |= ControlFlags::CSTOPB;
        }
        t.control_chars[SpecialCharacterIndices::VMIN as usize] = 1;
        t.control_chars[SpecialCharacterIndices::VTIME as usize] = 0;
        Ok(())
    }

    /// Opens the port with `s` (see [`configure`]), its buffers emptied.
    pub fn open(path: &Path, s: Settings) -> std::io::Result<Serial> {
        opened(path, s, false)
    }

    /// Opens the port as [`open`] does, unless a process of this machine
    /// holds it open ([`super::held`]) or another holds its lock: then it
    /// fails with `EBUSY`, its settings and buffers untouched. The port is
    /// held with an exclusive lock (`flock`) until it is closed.
    pub fn open_exclusive(path: &Path, s: Settings) -> std::io::Result<Serial> {
        s.check()?;
        if super::held(path) {
            return Err(busy());
        }
        opened(path, s, true)
    }

    /// An exclusive lock on the port's open file, by another descriptor of
    /// it; `EBUSY` when another holds one.
    pub(super) fn lock(file: &std::fs::File) -> std::io::Result<Flock<std::fs::File>> {
        match Flock::lock(file.try_clone()?, FlockArg::LockExclusiveNonblock) {
            Ok(l) => Ok(l),
            Err((_, Errno::EWOULDBLOCK)) => Err(busy()),
            Err((_, e)) => Err(errno(e)),
        }
    }

    fn opened(path: &Path, s: Settings, exclusive: bool) -> std::io::Result<Serial> {
        s.check()?;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags((OFlag::O_NOCTTY | OFlag::O_NONBLOCK).bits())
            .open(path)?;
        // Locked before anything is changed on it.
        let lock = if exclusive { Some(lock(&file)?) } else { None };
        let mut t = termios::tcgetattr(&file).map_err(errno)?;
        configure(&mut t, s)?;
        termios::tcsetattr(&file, SetArg::TCSANOW, &t).map_err(errno)?;
        let _ = termios::tcflush(&file, FlushArg::TCIOFLUSH);
        let writer = file.try_clone()?;
        Ok(Serial {
            rx: pipe::Receiver::from_file_unchecked(file)?,
            tx: pipe::Sender::from_file_unchecked(writer)?,
            _lock: lock,
        })
    }

    impl AsyncRead for Serial {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.rx).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for Serial {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            data: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            Pin::new(&mut self.tx).poll_write(cx, data)
        }
        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.tx).poll_flush(cx)
        }
        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.tx).poll_shutdown(cx)
        }
    }
}

/// Elsewhere there is no port to open.
#[cfg(not(unix))]
pub struct Serial;

#[cfg(not(unix))]
pub fn open(_path: &Path, s: Settings) -> io::Result<Serial> {
    s.check()?;
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "serial ports are opened on Linux and other Unix systems only",
    ))
}

#[cfg(not(unix))]
pub fn open_exclusive(path: &Path, s: Settings) -> io::Result<Serial> {
    if held(path) {
        return Err(busy());
    }
    open(path, s)
}

#[cfg(not(unix))]
impl tokio::io::AsyncRead for Serial {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        _buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::task::Poll::Ready(Err(io::ErrorKind::Unsupported.into()))
    }
}

#[cfg(not(unix))]
impl tokio::io::AsyncWrite for Serial {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        _data: &[u8],
    ) -> std::task::Poll<io::Result<usize>> {
        std::task::Poll::Ready(Err(io::ErrorKind::Unsupported.into()))
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

// ---------------------------------------------------------------- the ports there are

/// A serial port a person may pick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    /// What to open: the stable name under `/dev/serial/by-id` where there
    /// is one, else the device (`/dev/ttyUSB0`).
    pub path: PathBuf,
    /// The kernel's device name: `ttyUSB0`.
    pub device: String,
    /// The adapter's name from its stable name ("FTDI FT232R USB UART
    /// A10KXYZ1"), or the device name.
    pub title: String,
    /// The USB vendor and product, `vvvv:pppp`, where the kernel tells them.
    pub usb: Option<String>,
}

/// The serial ports of this machine (`/dev` and `/sys`).
pub fn list() -> Vec<Port> {
    ports(Path::new("/dev"), Path::new("/sys"))
}

/// The serial ports under `dev`, with what `sys` says of them: every stable
/// name under `serial/by-id`, then each `ttyUSB` and `ttyACM` none of them
/// names, at most 32 in all. The machine's own UARTs (`ttyS`, `ttyAMA`) are
/// left out: on a hub they are its radios'.
pub fn ports(dev: &Path, sys: &Path) -> Vec<Port> {
    let mut out: Vec<Port> = Vec::new();
    if let Ok(dir) = std::fs::read_dir(dev.join("serial/by-id")) {
        let mut named: Vec<(String, PathBuf)> = dir
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let real = std::fs::canonicalize(e.path()).ok()?;
                Some((name, real))
            })
            .collect();
        named.sort();
        for (name, real) in named {
            let Some(device) = real.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            if out.iter().any(|p| p.device == device) {
                continue;
            }
            out.push(Port {
                path: dev.join("serial/by-id").join(&name),
                usb: usb_id(sys, &device),
                title: adapter_name(&name).unwrap_or_else(|| device.clone()),
                device,
            });
        }
    }
    if let Ok(dir) = std::fs::read_dir(dev) {
        let mut plain: Vec<String> = dir
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| {
                ["ttyUSB", "ttyACM"].iter().any(|p| {
                    n.strip_prefix(p)
                        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
                })
            })
            .collect();
        plain.sort_by_key(|n| {
            let digits: String = n.chars().filter(char::is_ascii_digit).collect();
            (n.starts_with("ttyACM"), digits.parse::<u32>().unwrap_or(0))
        });
        for device in plain {
            if out.iter().any(|p| p.device == device) {
                continue;
            }
            out.push(Port {
                path: dev.join(&device),
                usb: usb_id(sys, &device),
                title: device.clone(),
                device,
            });
        }
    }
    out.truncate(32);
    out
}

/// "usb-FTDI_FT232R_USB_UART_A10KXYZ1-if00-port0" as "FTDI FT232R USB UART A10KXYZ1".
fn adapter_name(by_id: &str) -> Option<String> {
    let mut s = by_id;
    for prefix in ["usb-", "pci-", "platform-"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest;
            break;
        }
    }
    if let Some(at) = s.rfind("-if")
        && s[at + 3..]
            .split('-')
            .next()
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        s = &s[..at];
    }
    let words: Vec<&str> = s.split('_').filter(|w| !w.is_empty()).collect();
    let name = words.join(" ");
    (!name.is_empty()).then(|| name.chars().take(80).collect())
}

/// The USB vendor and product of a tty, from the USB device above it in
/// `sys`: `class/tty/<name>/device` is its interface (ttyACM) or a child of
/// it (ttyUSB).
fn usb_id(sys: &Path, device: &str) -> Option<String> {
    let mut at = std::fs::canonicalize(sys.join("class/tty").join(device).join("device")).ok()?;
    for _ in 0..5 {
        let read = |f: &str| {
            std::fs::read_to_string(at.join(f))
                .ok()
                .map(|s| s.trim().to_owned())
        };
        if let (Some(v), Some(p)) = (read("idVendor"), read("idProduct")) {
            return Some(format!("{}:{}", v.to_ascii_lowercase(), p.to_ascii_lowercase()));
        }
        at = at.parent()?.to_path_buf();
    }
    None
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn framings_read_and_said() {
        assert_eq!(Settings::B115200_8N1.framing(), "8N1");
        assert_eq!(Settings::B9600_7E1.framing(), "7E1");
        assert_eq!(Settings::parse(9_600, "7e1"), Some(Settings::B9600_7E1));
        assert_eq!(Settings::parse(115_200, "8N1"), Some(Settings::B115200_8N1));
        assert_eq!(
            Settings::parse(19_200, "8O2"),
            Some(Settings::new(19_200, 8, Parity::Odd, 2))
        );
        assert_eq!(Settings::parse(9_600, "6N1"), None);
        assert_eq!(Settings::parse(9_600, "8X1"), None);
        assert_eq!(Settings::parse(12_345, "8N1"), None);
        assert!(Settings::new(9_600, 9, Parity::None, 1).check().is_err());
    }

    #[test]
    fn adapters_are_named_from_their_stable_names() {
        assert_eq!(
            adapter_name("usb-FTDI_FT232R_USB_UART_A10KXYZ1-if00-port0").as_deref(),
            Some("FTDI FT232R USB UART A10KXYZ1")
        );
        assert_eq!(
            adapter_name("usb-Prolific_Technology_Inc._USB-Serial_Controller-if00-port0").as_deref(),
            Some("Prolific Technology Inc. USB-Serial Controller")
        );
        assert_eq!(
            adapter_name("usb-1a86_USB_Serial-if00").as_deref(),
            Some("1a86 USB Serial")
        );
    }

    #[test]
    fn reasons_are_plain() {
        let p = Path::new("/dev/ttyUSB0");
        assert!(explain(p, &io::Error::from_raw_os_error(13)).contains("dialout"));
        assert!(explain(p, &io::Error::from_raw_os_error(2)).contains("plugged in"));
        assert!(explain(p, &io::Error::from_raw_os_error(16)).contains("another program"));
    }

    /// A machine's `/dev` and `/sys` as the kernel lays them out: an FTDI
    /// cable with a stable name, a CH340 cable without one, a CDC device,
    /// and the machine's own UART, which is not offered.
    #[cfg(unix)]
    #[test]
    fn ports_are_listed_with_their_usb_ids() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("homesm-serial-ports-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dev = root.join("dev");
        let sys = root.join("sys");
        std::fs::create_dir_all(dev.join("serial/by-id")).unwrap();
        for d in ["ttyUSB0", "ttyUSB1", "ttyACM0", "ttyS1", "ttyAMA0", "ttyUSBx"] {
            std::fs::write(dev.join(d), b"").unwrap();
        }
        symlink(
            "../../ttyUSB0",
            dev.join("serial/by-id/usb-FTDI_FT232R_USB_UART_A10KXYZ1-if00-port0"),
        )
        .unwrap();
        // The USB devices: ttyUSB0 below interface 1-1:1.0 of 0403:6001;
        // ttyACM0 the interface 1-2:1.0 of 2341:0043 itself.
        let usb = sys.join("devices/usb1");
        let ftdi = usb.join("1-1");
        std::fs::create_dir_all(ftdi.join("1-1:1.0/ttyUSB0")).unwrap();
        std::fs::write(ftdi.join("idVendor"), "0403\n").unwrap();
        std::fs::write(ftdi.join("idProduct"), "6001\n").unwrap();
        let acm = usb.join("1-2");
        std::fs::create_dir_all(acm.join("1-2:1.0")).unwrap();
        std::fs::write(acm.join("idVendor"), "2341\n").unwrap();
        std::fs::write(acm.join("idProduct"), "0043\n").unwrap();
        let class = sys.join("class/tty");
        for (tty, device) in [
            ("ttyUSB0", ftdi.join("1-1:1.0/ttyUSB0")),
            ("ttyACM0", acm.join("1-2:1.0")),
        ] {
            std::fs::create_dir_all(class.join(tty)).unwrap();
            symlink(device, class.join(tty).join("device")).unwrap();
        }
        let found = ports(&dev, &sys);
        let shown: Vec<(&str, &str, Option<&str>)> = found
            .iter()
            .map(|p| (p.device.as_str(), p.title.as_str(), p.usb.as_deref()))
            .collect();
        assert_eq!(
            shown,
            [
                ("ttyUSB0", "FTDI FT232R USB UART A10KXYZ1", Some("0403:6001")),
                ("ttyUSB1", "ttyUSB1", None),
                ("ttyACM0", "ttyACM0", Some("2341:0043")),
            ]
        );
        assert_eq!(
            found[0].path,
            dev.join("serial/by-id/usb-FTDI_FT232R_USB_UART_A10KXYZ1-if00-port0")
        );
        assert_eq!(found[1].path, dev.join("ttyUSB1"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The framing a port is given: the attributes `configure` sets for each
    /// framing, and on a port opened with it what a pseudo-terminal keeps of
    /// them (its speed, raw input with the parity check, no flow control and
    /// no hang-up); Linux's pseudo-terminals always read back 8 bits without
    /// parity, so the data bits and parity are checked on the attributes.
    #[cfg(unix)]
    #[test]
    fn the_port_is_framed_as_asked() {
        use nix::sys::termios::{self, BaudRate, ControlFlags, InputFlags, LocalFlags};
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            for (s, cs, parity, odd, two, baud) in [
                (
                    Settings::B115200_8N1,
                    ControlFlags::CS8,
                    false,
                    false,
                    false,
                    BaudRate::B115200,
                ),
                (
                    Settings::B9600_7E1,
                    ControlFlags::CS7,
                    true,
                    false,
                    false,
                    BaudRate::B9600,
                ),
                (
                    Settings::new(19_200, 8, Parity::Odd, 2),
                    ControlFlags::CS8,
                    true,
                    true,
                    true,
                    BaudRate::B19200,
                ),
            ] {
                let pty = nix::pty::openpty(None, None).unwrap();
                let mut t = termios::tcgetattr(&pty.slave).unwrap();
                configure(&mut t, s).unwrap();
                let c = t.control_flags;
                let f = s.framing();
                assert_eq!(c & ControlFlags::CSIZE, cs, "{f}");
                assert_eq!(c.contains(ControlFlags::PARENB), parity, "{f}");
                assert_eq!(c.contains(ControlFlags::PARODD), odd, "{f}");
                assert_eq!(c.contains(ControlFlags::CSTOPB), two, "{f}");
                assert!(c.contains(ControlFlags::CLOCAL | ControlFlags::CREAD), "{f}");
                assert!(!c.intersects(ControlFlags::HUPCL | ControlFlags::CRTSCTS), "{f}");
                assert_eq!(t.input_flags.contains(InputFlags::INPCK), parity, "{f}");
                assert!(
                    !t.input_flags
                        .intersects(InputFlags::IGNPAR | InputFlags::PARMRK | InputFlags::ISTRIP),
                    "{f}"
                );
                assert!(
                    !t.local_flags.intersects(LocalFlags::ICANON | LocalFlags::ECHO),
                    "{f}"
                );
                assert_eq!(termios::cfgetospeed(&t), baud, "{f}");

                let path = nix::unistd::ttyname(&pty.slave).unwrap();
                let _port = open(&path, s).unwrap();
                let t = termios::tcgetattr(&pty.slave).unwrap();
                assert_eq!(termios::cfgetispeed(&t), baud, "{f}");
                assert_eq!(termios::cfgetospeed(&t), baud, "{f}");
                assert_eq!(t.input_flags.contains(InputFlags::INPCK), parity, "{f}");
                assert!(
                    !t.local_flags.intersects(LocalFlags::ICANON | LocalFlags::ECHO),
                    "{f}"
                );
                assert!(t.control_flags.contains(ControlFlags::CLOCAL), "{f}");
                assert!(
                    !t.control_flags
                        .intersects(ControlFlags::HUPCL | ControlFlags::CRTSCTS),
                    "{f}"
                );
            }
            let pty = nix::pty::openpty(None, None).unwrap();
            let mut t = termios::tcgetattr(&pty.slave).unwrap();
            assert!(configure(&mut t, Settings::new(12_345, 8, Parity::None, 1)).is_err());
            let path = nix::unistd::ttyname(&pty.slave).unwrap();
            assert!(open(&path, Settings::new(9_600, 6, Parity::None, 1)).is_err());
        });
    }

    /// The devices processes hold, from a `/proc` laid out as the kernel
    /// does: what is not under `/dev`, and what is not a process, left out.
    #[cfg(unix)]
    #[test]
    fn the_ports_processes_hold_are_read_from_proc() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("homesm-serial-proc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (pid, fd, target) in [
            ("812", "0", "/dev/null"),
            ("812", "7", "/dev/ttyUSB0"),
            ("812", "8", "socket:[48211]"),
            ("1440", "3", "/dev/ttyACM0"),
            ("1440", "4", "/var/log/syslog"),
            ("self", "5", "/dev/ttyUSB3"),
        ] {
            let dir = root.join(pid).join("fd");
            std::fs::create_dir_all(&dir).unwrap();
            symlink(target, dir.join(fd)).unwrap();
        }
        // A process whose descriptors may not be read has no fd folder here.
        std::fs::create_dir_all(root.join("2001")).unwrap();
        std::fs::write(root.join("uptime"), b"1.0 1.0").unwrap();
        let held = held_in(&root);
        let mut got: Vec<&Path> = held.iter().map(PathBuf::as_path).collect();
        got.sort();
        assert_eq!(
            got,
            [
                Path::new("/dev/null"),
                Path::new("/dev/ttyACM0"),
                Path::new("/dev/ttyUSB0")
            ]
        );
        assert!(held_in(&root.join("none")).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A port another holds, here this test's own descriptor of a
    /// pseudo-terminal, is not opened alone, by its own name or a link to
    /// it, and keeps its settings; once let go it is, and is then held: a
    /// second opening alone is refused, and so is another lock on it.
    #[cfg(unix)]
    #[test]
    fn a_port_another_holds_is_not_opened_alone() {
        use nix::sys::termios::{self, BaudRate};
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let pty = nix::pty::openpty(None, None).unwrap();
            let path = nix::unistd::ttyname(&pty.slave).unwrap();
            let before = termios::cfgetospeed(&termios::tcgetattr(&pty.slave).unwrap());
            assert_ne!(before, BaudRate::B9600);
            let link = std::env::temp_dir().join(format!("homesm-serial-held-{}", std::process::id()));
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(held(&path) && held(&link));
            for p in [&path, &link] {
                let e = open_exclusive(p, Settings::B9600_7E1).err().unwrap();
                assert_eq!(e.raw_os_error(), Some(16), "{e}");
                assert!(explain(p, &e).contains("another program holds"));
            }
            let t = termios::tcgetattr(&pty.slave).unwrap();
            assert_eq!(termios::cfgetospeed(&t), before);
            // Let go: opened, and held.
            drop(pty.slave);
            assert!(!held(&path));
            let port = open_exclusive(&link, Settings::B115200_8N1).unwrap();
            assert!(held(&path));
            let e = open_exclusive(&path, Settings::B9600_7E1).err().unwrap();
            assert_eq!(e.raw_os_error(), Some(16));
            // Its lock, which a program that locks its ports is refused.
            let other = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap();
            assert_eq!(unix::lock(&other).err().unwrap().raw_os_error(), Some(16));
            drop(port);
            let locked = unix::lock(&other).unwrap();
            drop(locked);
            drop(other);
            std::fs::remove_file(&link).unwrap();
        });
    }

    /// Bytes go through the port both ways.
    #[cfg(unix)]
    #[test]
    fn bytes_pass_both_ways() {
        use std::io::{Read, Write};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let pty = nix::pty::openpty(None, None).unwrap();
            let path = nix::unistd::ttyname(&pty.slave).unwrap();
            let mut port = open(&path, Settings::B115200_8N1).unwrap();
            let mut master = std::fs::File::from(pty.master);
            master.write_all(b"/ISK5\r\n").unwrap();
            let mut got = [0u8; 7];
            port.read_exact(&mut got).await.unwrap();
            assert_eq!(&got, b"/ISK5\r\n");
            port.write_all(b"AT\r").await.unwrap();
            port.flush().await.unwrap();
            let mut back = [0u8; 3];
            master.read_exact(&mut back).unwrap();
            assert_eq!(&back, b"AT\r");
        });
    }
}
