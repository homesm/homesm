//! The modem's port: which `ttyUSB` it is, and the port itself, opened raw
//! at 115,200 baud, 8N1, by the shared serial crate (`homesm-serial`) and
//! read through the reactor, without a thread of its own.
//!
//! The SIMCom A76xx in its RNDIS mode (USB `1e0e:9011`) has its primary AT
//! port on USB interface 4 and its PPP port, which takes AT commands too, on
//! interface 5 (ModemManager's rules for it). The hub's
//! own software (`smhub-services` 2.0) uses the highest `ttyUSB` of the
//! modem, so HomeSM takes interface 4's port, or 5's when 4's is that one.

use std::path::{Path, PathBuf};

pub const VENDOR: &str = "1e0e";
pub const PRODUCT: &str = "9011";
/// The interfaces that take AT commands, in the order HomeSM tries them.
const AT_INTERFACES: [u8; 2] = [4, 5];

/// The modem's serial ports: (USB interface, `/dev/ttyUSBn`).
fn ports(sys: &Path) -> Vec<(u8, String)> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir(sys.join("bus/usb-serial/devices")) else {
        return out;
    };
    for e in dir.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(real) = std::fs::canonicalize(e.path()) else {
            continue;
        };
        // .../1-1.2/1-1.2:1.4/ttyUSB2: the interface, then the device.
        let Some(interface) = real.parent() else {
            continue;
        };
        let Some(device) = interface.parent() else {
            continue;
        };
        let read = |p: PathBuf| std::fs::read_to_string(p).map(|s| s.trim().to_owned()).ok();
        if read(device.join("idVendor")).as_deref() != Some(VENDOR)
            || read(device.join("idProduct")).as_deref() != Some(PRODUCT)
        {
            continue;
        }
        let Some(number) =
            read(interface.join("bInterfaceNumber")).and_then(|n| u8::from_str_radix(&n, 16).ok())
        else {
            continue;
        };
        out.push((number, name));
    }
    out.sort_by_key(|p| tty_number(&p.1));
    out
}

fn tty_number(name: &str) -> u32 {
    name.trim_start_matches(|c: char| !c.is_ascii_digit())
        .parse()
        .unwrap_or(0)
}

/// The port HomeSM uses, or why there is none.
pub fn find(sys: &Path, dev: &Path) -> Result<PathBuf, String> {
    let all = ports(sys);
    if all.is_empty() {
        return Err("the hub's LTE modem is not on USB".into());
    }
    let highest = all.last().map(|p| p.1.clone());
    for want in AT_INTERFACES {
        if let Some((_, name)) = all.iter().find(|(n, _)| *n == want)
            && Some(name) != highest.as_ref()
        {
            return Ok(dev.join(name));
        }
    }
    Err(format!(
        "the modem shows no AT port beside the one the hub's own software uses ({})",
        highest.unwrap_or_default()
    ))
}

/// Whether the hub has a modem fitted (`4g_check`, active low), when the
/// hub's GPIO tools can tell; read as it is, never changing the line.
pub async fn fitted() -> Option<bool> {
    let run = tokio::process::Command::new("gpioget")
        .args(["--as-is", "--numeric", "4g_check"])
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(std::time::Duration::from_secs(2), run)
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    match String::from_utf8_lossy(&out.stdout).trim() {
        "0" => Some(true),
        "1" => Some(false),
        _ => None,
    }
}

/// Why a port cannot be opened, in plain words.
pub fn explain(path: &Path, e: &std::io::Error) -> String {
    let p = path.display();
    match e.raw_os_error() {
        Some(16) => format!(
            "another program holds the modem's port {p} for itself (on an SMHUB, ModemManager does so while it runs)"
        ),
        Some(13) | Some(1) => format!("HomeSM may not open {p}: its user needs the group dialout"),
        Some(2) | Some(19) | Some(6) => format!("the modem's port {p} is gone"),
        _ => format!("{p} cannot be opened: {e}"),
    }
}

/// The port, as the shared crate opens it.
pub use homesm_serial::Serial;

/// Opens the modem's port: raw, 115,200 baud, 8N1, no flow control, and no
/// hang up when it is closed (closing must not drop the modem's DTR).
pub fn open(path: &Path) -> std::io::Result<Serial> {
    homesm_serial::open(path, homesm_serial::Settings::B115200_8N1)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// A sysfs of a modem with serial ports on interfaces 2 to 6.
    fn sysfs(root: &Path, interfaces: &[u8]) {
        let dev = root.join("devices/usb1/1-1/1-1.2");
        std::fs::create_dir_all(&dev).unwrap();
        std::fs::write(dev.join("idVendor"), "1e0e\n").unwrap();
        std::fs::write(dev.join("idProduct"), "9011\n").unwrap();
        let links = root.join("bus/usb-serial/devices");
        std::fs::create_dir_all(&links).unwrap();
        for (n, i) in interfaces.iter().enumerate() {
            let iface = dev.join(format!("1-1.2:1.{i}"));
            let tty = iface.join(format!("ttyUSB{n}"));
            std::fs::create_dir_all(&tty).unwrap();
            std::fs::write(iface.join("bInterfaceNumber"), format!("{i:02x}\n")).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(&tty, links.join(format!("ttyUSB{n}"))).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_at_port_beside_the_hubs_own() {
        let root = std::env::temp_dir().join(format!("homesm-hub-port-{}", homesm_base::ids::random(6)));
        sysfs(&root.join("a"), &[2, 3, 4, 5, 6]);
        assert_eq!(
            find(&root.join("a"), Path::new("/dev")).unwrap(),
            Path::new("/dev/ttyUSB2")
        );
        // Interfaces 2 to 4 only: the hub's software takes ttyUSB2 (4), HomeSM none.
        sysfs(&root.join("b"), &[2, 3, 4]);
        assert!(
            find(&root.join("b"), Path::new("/dev"))
                .unwrap_err()
                .contains("ttyUSB2")
        );
        // 2 to 5: the hub's software takes 5's, homesm 4's.
        sysfs(&root.join("c"), &[2, 3, 4, 5]);
        assert_eq!(
            find(&root.join("c"), Path::new("/dev")).unwrap(),
            Path::new("/dev/ttyUSB2")
        );
        assert!(
            find(&root.join("none"), Path::new("/dev"))
                .unwrap_err()
                .contains("not on USB")
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn reasons() {
        let p = Path::new("/dev/ttyUSB2");
        assert!(explain(p, &std::io::Error::from_raw_os_error(16)).contains("ModemManager"));
        assert!(explain(p, &std::io::Error::from_raw_os_error(13)).contains("dialout"));
    }
}
