//! The hub's infrared receiver and transmitter, through the kernel's LIRC
//! devices in their default modes: the receiver is read as raw timings
//! ("mode2"), the transmitter is written pulses and spaces and sends them at
//! its default carrier, 38 kHz. No other setting is changed.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use tokio::sync::mpsc;

/// What the receiver reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sample {
    Pulse(u32),
    Space(u32),
    /// The receiver's own end of a press (a timeout or an overflow).
    End,
    Failed(String),
}

/// The LIRC devices found: an rc device that decodes (it has `protocols`)
/// receives; one without sends.
#[derive(Debug, Clone, Default)]
pub struct Found {
    pub receiver: Option<PathBuf>,
    pub transmitter: Option<PathBuf>,
}

pub fn find() -> Found {
    let mut found = Found::default();
    let Ok(entries) = std::fs::read_dir("/sys/class/lirc") else {
        return found;
    };
    let mut names: Vec<String> = entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("lirc"))
        .collect();
    names.sort();
    for name in names {
        let dev = PathBuf::from(format!("/dev/{name}"));
        let receives = Path::new("/sys/class/lirc")
            .join(&name)
            .join("device/protocols")
            .exists();
        if receives {
            found.receiver.get_or_insert(dev);
        } else {
            found.transmitter.get_or_insert(dev);
        }
    }
    found
}

fn explain(path: &Path, e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        format!(
            "{} cannot be opened: permission denied. The user HomeSM runs as needs the group that owns it (on an SMHUB, gpio).",
            path.display()
        )
    } else {
        format!("{} cannot be opened: {e}", path.display())
    }
}

/// Opens the receiver and reads it on a thread of its own until the module
/// ends.
pub fn start_receiver(path: &Path, tx: mpsc::Sender<Sample>) -> Result<(), String> {
    let mut file = std::fs::File::open(path).map_err(|e| explain(path, &e))?;
    let shown = path.display().to_string();
    std::thread::Builder::new()
        .name("ir-receiver".into())
        .spawn(move || {
            let mut buf = [0u8; 4 * 128];
            let mut kept: Vec<u8> = Vec::with_capacity(8);
            loop {
                let n = match file.read(&mut buf) {
                    Ok(0) => {
                        let _ = tx.blocking_send(Sample::Failed(format!("{shown} closed")));
                        return;
                    }
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        let _ = tx.blocking_send(Sample::Failed(format!("reading {shown} failed: {e}")));
                        return;
                    }
                };
                kept.extend_from_slice(&buf[..n]);
                let whole = kept.len() / 4 * 4;
                for w in kept[..whole].as_chunks::<4>().0 {
                    let v = u32::from_le_bytes(*w);
                    let d = v & 0x00FF_FFFF;
                    let s = match v >> 24 {
                        0 => Sample::Space(d),
                        1 => Sample::Pulse(d),
                        3 | 4 => Sample::End,
                        _ => continue,
                    };
                    if tx.blocking_send(s).is_err() {
                        return;
                    }
                }
                kept.drain(..whole);
            }
        })
        .map_err(|e| format!("cannot start reading {}: {e}", path.display()))?;
    Ok(())
}

/// Checks that the transmitter can be opened for sending.
pub fn check_transmitter(path: &Path) -> Result<(), String> {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .map(|_| ())
        .map_err(|e| explain(path, &e))
}

/// Sends one frame; blocks until the transmitter has sent it.
pub fn send(path: &Path, frame: &[u32]) -> Result<(), String> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|e| explain(path, &e))?;
    let bytes: Vec<u8> = frame.iter().flat_map(|d| d.to_le_bytes()).collect();
    file.write_all(&bytes)
        .map_err(|e| format!("sending on {} failed: {e}", path.display()))
}
