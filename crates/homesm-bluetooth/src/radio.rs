//! Between the module and whatever hears the radio: BlueZ on the system bus
//! (`bluez`) or the simulated radio (`fake`), and ESPHome's Bluetooth
//! proxies (`proxy`), each with a number of its own (BlueZ's is 0).

use crate::adv::{Addr, Advert};
use crate::proxy::Link;

/// Notes waiting for the module, from every radio together, at most; a
/// radio that is ahead drops the newest and says how many it dropped.
pub const QUEUE: usize = 512;

/// BlueZ's (or the simulated radio's) number among the radios.
pub const BLUEZ: u16 = 0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Starting,
    /// Hearing advertisements. `passive`: through BlueZ's advertisement
    /// monitor, which scans passively; otherwise through discovery, which
    /// scans actively all the time. `active`: an active scan runs now.
    Listening {
        adapter: String,
        passive: bool,
        active: bool,
    },
    /// Nothing can be heard, and why, in plain words.
    Unavailable(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Note {
    State(State),
    /// BlueZ heard a device or learned something new of it.
    Heard(Advert),
    /// The advertisement monitor says a device is in range again.
    Found(Addr),
    /// The advertisement monitor says a device has not been heard for its
    /// time-out.
    Lost(Addr),
    /// BlueZ forgot a device it had not heard for a while.
    Gone(Addr),
    /// How the proxy with this number is doing.
    Link(u16, Link),
    /// The proxy with this number heard an advertisement a family can read.
    Proxied(u16, Advert),
}

/// What the module asks of the radio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ctl {
    /// Scan actively (send scan requests) as well, or stop doing so.
    Active(bool),
}
