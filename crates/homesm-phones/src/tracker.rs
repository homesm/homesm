//! The module's state, free of sockets: the phones it follows, what the
//! neighbour table and the arrival listener say about each, and when a
//! phone counts as gone. Fed by the Linux engine (`linux.rs`) or by a fake
//! in tests. All timing is a monotonic [`Instant`] passed in, so the state
//! is tested without a clock.

use std::net::IpAddr;
use std::time::{Duration, Instant};

/// A hardware (MAC) address: six bytes.
pub type Mac = [u8; 6];

/// Phones followed at most ([the module](../../../docs/modules/phones.md)).
pub const MAX_PHONES: usize = 16;
/// Addresses kept for one phone, to probe it: its IPv4 and its IPv6.
pub const MAX_IPS: usize = 4;
/// The leave delay a phone's `present` may be given, in minutes.
pub const GONE_MIN_MINUTES: u64 = 2;
pub const GONE_MAX_MINUTES: u64 = 30;
pub const GONE_DEFAULT_MINUTES: u64 = 10;

/// A MAC as twelve lowercase hexadecimal digits, no separators.
pub fn mac_hex(mac: &Mac) -> String {
    let mut s = String::with_capacity(12);
    for b in mac {
        s.push(char::from_digit((b >> 4) as u32, 16).unwrap_or('0'));
        s.push(char::from_digit((b & 0xf) as u32, 16).unwrap_or('0'));
    }
    s
}

/// A MAC as `a4:c1:38:56:53:84`, for people.
pub fn mac_colons(mac: &Mac) -> String {
    let mut s = String::with_capacity(17);
    for (i, b) in mac.iter().enumerate() {
        if i > 0 {
            s.push(':');
        }
        s.push(char::from_digit((b >> 4) as u32, 16).unwrap_or('0'));
        s.push(char::from_digit((b & 0xf) as u32, 16).unwrap_or('0'));
    }
    s
}

/// A MAC's twelve hex digits back into bytes.
pub fn mac_from_hex(hex: &str) -> Option<Mac> {
    if hex.len() != 12 {
        return None;
    }
    let mut mac = [0u8; 6];
    for (i, b) in mac.iter_mut().enumerate() {
        *b = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(mac)
}

/// Whether a MAC is a per-network private one: the locally administered bit
/// is set and it is not a multicast or all-zero address. Phones set this on
/// a randomised address (iOS, Android), so it is what the home's phones
/// carry, not a maker's OUI.
pub fn is_private_mac(mac: &Mac) -> bool {
    mac[0] & 0x02 != 0 && mac[0] & 0x01 == 0 && *mac != [0; 6]
}

/// A device heard by ARP: its MAC, its IPv4 address where the frame gives
/// one, and whether it was joining the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heard {
    pub mac: Mac,
    pub ip: Option<IpAddr>,
    pub joined: bool,
}

/// One line of the kernel's neighbour table: an address, the MAC behind it,
/// and whether the entry has a usable answer (a MAC and a state that is not
/// `failed` or `incomplete`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Neigh {
    pub ip: IpAddr,
    pub mac: Mac,
    pub answered: bool,
}

/// A change to a phone's presence, to report with [`crate::presence`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub id: String,
    pub present: bool,
}

/// A phone a person added, followed by its MAC.
#[derive(Debug, Clone)]
struct Phone {
    id: String,
    mac: Mac,
    present: Option<bool>,
    last_answer: Option<Instant>,
    /// Since when the module has been looking for it (a core subscribed, or
    /// it was added): its leave delay counts from here at the earliest, and
    /// one not heard in that time is away. `None` while nobody listens.
    since: Option<Instant>,
    /// The addresses it last answered at, newest first, to probe it.
    ips: Vec<IpAddr>,
}

/// The phones followed and what is known of each. The candidate list (what
/// is on the network but not followed) is [`Seen`], kept apart because it
/// holds no state between restarts.
pub struct Tracker {
    phones: Vec<Phone>,
    gone: Duration,
}

impl Tracker {
    /// A tracker whose leave delay is `gone_minutes`, clamped to 2–30.
    pub fn new(gone_minutes: u64) -> Tracker {
        Tracker {
            phones: Vec::new(),
            gone: minutes(gone_minutes),
        }
    }

    /// How long a phone goes without an answer before it counts as gone.
    pub fn hold(&self) -> Duration {
        self.gone
    }

    /// The module starts looking now (a core subscribed): a phone's leave
    /// delay counts from now at the earliest, and one not heard by then is
    /// away.
    pub fn watch_from(&mut self, now: Instant) {
        for p in &mut self.phones {
            p.since = Some(now);
        }
    }

    /// Nobody listens: no phone's leave delay runs until the module looks
    /// again, since it sends no probes meanwhile.
    pub fn stop_watching(&mut self) {
        for p in &mut self.phones {
            p.since = None;
        }
    }

    /// The next moment a phone may turn away, for an exact timer: its leave
    /// delay after its last answer, or after the module started looking for
    /// one never heard. `None` while nothing is pending.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.phones.iter().filter_map(|p| self.deadline(p)).min()
    }

    fn deadline(&self, p: &Phone) -> Option<Instant> {
        let since = p.since?;
        match p.present {
            Some(true) => Some(p.last_answer.map_or(since, |l| l.max(since)) + self.gone),
            None => Some(since + self.gone),
            Some(false) => None,
        }
    }

    /// Each phone's current presence, where it is known, to send again to
    /// a core that connects again.
    pub fn known(&self) -> Vec<(String, bool)> {
        self.phones
            .iter()
            .filter_map(|p| p.present.map(|present| (p.id.clone(), present)))
            .collect()
    }

    pub fn len(&self) -> usize {
        self.phones.len()
    }

    /// Kept beside `len` (clippy's `len_without_is_empty`); used in tests.
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.phones.is_empty()
    }

    pub fn has(&self, id: &str) -> bool {
        self.phones.iter().any(|p| p.id == id)
    }

    pub fn follows(&self, mac: &Mac) -> bool {
        self.phones.iter().any(|p| p.mac == *mac)
    }

    /// The id and MAC of every phone followed.
    pub fn phones(&self) -> impl Iterator<Item = (&str, &Mac)> {
        self.phones.iter().map(|p| (p.id.as_str(), &p.mac))
    }

    /// Each phone away or not yet seen, with the addresses to probe it at.
    /// A phone that has answered recently is left alone by the sweep.
    pub fn to_probe(&self) -> Vec<(String, Vec<IpAddr>)> {
        self.phones
            .iter()
            .map(|p| (p.id.clone(), p.ips.clone()))
            .collect()
    }

    /// Follows a phone by its MAC, with a stable id (`phone_<mac>`), its
    /// last addresses carried over. Returns the id, or `None` when the limit
    /// is reached or it is followed already.
    pub fn track(&mut self, mac: Mac, ips: Vec<IpAddr>, now: Instant) -> Option<&str> {
        if self.follows(&mac) || self.phones.len() >= MAX_PHONES {
            return None;
        }
        let id = format!("phone_{}", mac_hex(&mac));
        self.phones.push(Phone {
            id,
            mac,
            present: None,
            last_answer: None,
            since: Some(now),
            ips: bounded_ips(ips),
        });
        self.phones.last().map(|p| p.id.as_str())
    }

    /// Follows a phone that was stored. It is unknown until it answers, or
    /// until the leave delay has passed since the module started looking
    /// ([`Tracker::watch_from`]), when it is away.
    pub fn restore(&mut self, id: String, mac: Mac, ips: Vec<IpAddr>) {
        if self.follows(&mac) || self.phones.len() >= MAX_PHONES {
            return;
        }
        self.phones.push(Phone {
            id,
            mac,
            present: None,
            last_answer: None,
            since: None,
            ips: bounded_ips(ips),
        });
    }

    /// Stops following the phone with this id; `true` when it was followed.
    pub fn untrack(&mut self, id: &str) -> bool {
        let before = self.phones.len();
        self.phones.retain(|p| p.id != id);
        self.phones.len() != before
    }

    /// The MAC a phone's id names, for reporting a device.
    pub fn mac_of(&self, id: &str) -> Option<Mac> {
        self.phones.iter().find(|p| p.id == id).map(|p| p.mac)
    }

    /// The addresses a phone last answered at, newest first, to keep them.
    pub fn ips_of(&self, id: &str) -> Vec<IpAddr> {
        self.phones
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.ips.clone())
            .unwrap_or_default()
    }

    /// Takes in a reading of the neighbour table: a phone whose MAC answers
    /// is heard now; its addresses are learned. Returns the phones that
    /// became present.
    pub fn observe(&mut self, table: &[Neigh], now: Instant) -> Vec<Change> {
        let mut changes = Vec::new();
        for p in &mut self.phones {
            let heard: Vec<IpAddr> = table
                .iter()
                .filter(|n| n.answered && n.mac == p.mac)
                .map(|n| n.ip)
                .collect();
            if heard.is_empty() {
                continue;
            }
            for ip in heard {
                remember_ip(&mut p.ips, ip);
            }
            p.last_answer = Some(now);
            if p.present != Some(true) {
                p.present = Some(true);
                changes.push(Change {
                    id: p.id.clone(),
                    present: true,
                });
            }
        }
        changes
    }

    /// An arrival heard at once (the listener saw the phone's ARP): the
    /// phone is present now. Returns the change, if it was not present.
    pub fn arrival(&mut self, mac: &Mac, ip: Option<IpAddr>, now: Instant) -> Option<Change> {
        let p = self.phones.iter_mut().find(|p| p.mac == *mac)?;
        if let Some(ip) = ip {
            remember_ip(&mut p.ips, ip);
        }
        p.last_answer = Some(now);
        if p.present == Some(true) {
            return None;
        }
        p.present = Some(true);
        Some(Change {
            id: p.id.clone(),
            present: true,
        })
    }

    /// The leave delay has passed with no answer: the phones that turned
    /// away, those present and those never heard since the module started
    /// looking (after a restart, a phone that is not home is reported away
    /// once the delay has passed, not left unknown).
    pub fn tick(&mut self, now: Instant) -> Vec<Change> {
        let due: Vec<usize> = self
            .phones
            .iter()
            .enumerate()
            .filter(|(_, p)| self.deadline(p).is_some_and(|d| now >= d))
            .map(|(i, _)| i)
            .collect();
        let mut changes = Vec::new();
        for i in due {
            if let Some(p) = self.phones.get_mut(i) {
                p.present = Some(false);
                changes.push(Change {
                    id: p.id.clone(),
                    present: false,
                });
            }
        }
        changes
    }

    /// Whether a phone is currently present (for a snapshot of its value).
    #[allow(dead_code)]
    pub fn present(&self, id: &str) -> Option<bool> {
        self.phones.iter().find(|p| p.id == id).and_then(|p| p.present)
    }

    /// A phone is away and has not answered for a while: the sweep may look
    /// for it on a new address. True while at least one followed phone is
    /// away or unknown, so the sweep runs only when it could help.
    pub fn any_away(&self) -> bool {
        self.phones.iter().any(|p| p.present != Some(true))
    }
}

/// A leave delay of `m` minutes, clamped to 2–30.
fn minutes(m: u64) -> Duration {
    Duration::from_secs(m.clamp(GONE_MIN_MINUTES, GONE_MAX_MINUTES) * 60)
}

/// At most [`MAX_IPS`] addresses, newest first, one per address.
fn bounded_ips(ips: Vec<IpAddr>) -> Vec<IpAddr> {
    let mut out: Vec<IpAddr> = Vec::new();
    for ip in ips {
        if !out.contains(&ip) && out.len() < MAX_IPS {
            out.push(ip);
        }
    }
    out
}

/// Moves `ip` to the front of a phone's addresses, keeping at most [`MAX_IPS`].
fn remember_ip(ips: &mut Vec<IpAddr>, ip: IpAddr) {
    ips.retain(|a| *a != ip);
    ips.insert(0, ip);
    ips.truncate(MAX_IPS);
}

/// A device on the network a person might add: its MAC, where it was seen,
/// and when, so "Add a phone" can list the newest and mark the one that
/// just joined. Holds no state between restarts; the module never keeps a
/// name, so a candidate's name (from mDNS) is passed in when the list is built.
#[derive(Debug, Default)]
pub struct Seen {
    entries: Vec<SeenEntry>,
}

#[derive(Debug, Clone)]
struct SeenEntry {
    mac: Mac,
    ip: IpAddr,
    at: Instant,
    /// Heard joining (its ARP broadcast) at this moment, if it was.
    joined: Option<Instant>,
}

/// A candidate for "Add a phone".
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub mac: Mac,
    pub ip: IpAddr,
    /// Its per-network address is a private (randomised) one.
    pub private: bool,
    /// It was heard joining in the last few seconds.
    pub just_joined: bool,
}

/// Candidates listed at most ([the module](../../../docs/modules/phones.md)).
pub const MAX_CANDIDATES: usize = 256;
/// How recently a phone must have joined to be marked "Just joined".
const JUST_JOINED: Duration = Duration::from_secs(20);
/// How long a candidate is remembered after it was last seen.
const CANDIDATE_TTL: Duration = Duration::from_secs(5 * 60);

impl Seen {
    /// Notes every neighbour of the table that has a MAC, at `now`.
    pub fn observe(&mut self, table: &[Neigh], now: Instant) {
        for n in table {
            if n.answered {
                self.note(n.mac, n.ip, now, false);
            }
        }
        self.forget_old(now);
    }

    /// Notes a phone heard joining (its ARP probe or announcement), which
    /// marks it "Just joined" in the list.
    pub fn joined(&mut self, mac: Mac, ip: IpAddr, now: Instant) {
        self.note(mac, ip, now, true);
    }

    /// Notes a device heard by any other ARP: seen now, not joining.
    pub fn heard(&mut self, mac: Mac, ip: IpAddr, now: Instant) {
        self.note(mac, ip, now, false);
    }

    fn note(&mut self, mac: Mac, ip: IpAddr, now: Instant, joined: bool) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.mac == mac) {
            e.ip = ip;
            e.at = now;
            if joined {
                e.joined = Some(now);
            }
        } else if self.entries.len() < MAX_CANDIDATES {
            self.entries.push(SeenEntry {
                mac,
                ip,
                at: now,
                joined: joined.then_some(now),
            });
        } else if let Some(oldest) = self
            .entries
            .iter_mut()
            .min_by_key(|e| e.at)
            .filter(|e| e.at < now.checked_sub(CANDIDATE_TTL).unwrap_or(now))
        {
            *oldest = SeenEntry {
                mac,
                ip,
                at: now,
                joined: joined.then_some(now),
            };
        }
    }

    fn forget_old(&mut self, now: Instant) {
        self.entries
            .retain(|e| now.saturating_duration_since(e.at) < CANDIDATE_TTL);
    }

    /// The candidates to offer, newest first, leaving out the MACs already
    /// followed. The one that just joined comes first.
    pub fn candidates(&self, followed: &Tracker, now: Instant) -> Vec<Candidate> {
        let mut out: Vec<(&SeenEntry, bool)> = self
            .entries
            .iter()
            .filter(|e| !followed.follows(&e.mac))
            .map(|e| {
                let just = e
                    .joined
                    .is_some_and(|j| now.saturating_duration_since(j) < JUST_JOINED);
                (e, just)
            })
            .collect();
        // The one that just joined first, then the most recently seen.
        out.sort_by(|a, b| b.1.cmp(&a.1).then(b.0.at.cmp(&a.0.at)));
        out.into_iter()
            .map(|(e, just)| Candidate {
                mac: e.mac,
                ip: e.ip,
                private: is_private_mac(&e.mac),
                just_joined: just,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn ip(a: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(192, 168, 1, a))
    }

    fn neigh(a: u8, mac: Mac, answered: bool) -> Neigh {
        Neigh {
            ip: ip(a),
            mac,
            answered,
        }
    }

    const PHONE: Mac = [0xa6, 0x62, 0x12, 0x34, 0x56, 0x01];
    const OTHER: Mac = [0x5a, 0xe6, 0xc5, 0x12, 0x34, 0x56];

    #[test]
    fn a_mac_round_trips_and_is_recognised_as_private() {
        assert_eq!(mac_hex(&PHONE), "a66212345601");
        assert_eq!(mac_colons(&PHONE), "a6:62:12:34:56:01");
        assert_eq!(mac_from_hex("a66212345601"), Some(PHONE));
        assert_eq!(mac_from_hex("nope"), None);
        // Locally administered bit (0x02) set: a per-network private address.
        assert!(is_private_mac(&PHONE));
        // A real OUI (unicast, universally administered): not private.
        assert!(!is_private_mac(&[0x70, 0xc9, 0x12, 0x12, 0x34, 0x56]));
        // Multicast and all-zero are not phone addresses.
        assert!(!is_private_mac(&[0x03, 0, 0, 0, 0, 0]));
        assert!(!is_private_mac(&[0; 6]));
    }

    #[test]
    fn a_phone_arrives_at_once_and_leaves_after_the_delay() {
        let t0 = Instant::now();
        let mut tr = Tracker::new(10);
        let id = tr.track(PHONE, vec![], t0).unwrap().to_owned();
        // A table with the phone answering: present at once.
        let changes = tr.observe(&[neigh(69, PHONE, true), neigh(12, OTHER, true)], t0);
        assert_eq!(
            changes,
            vec![Change {
                id: id.clone(),
                present: true
            }]
        );
        assert_eq!(tr.present(&id), Some(true));
        // It answered, so its address is known for probing.
        assert_eq!(tr.to_probe(), vec![(id.clone(), vec![ip(69)])]);
        // A second reading of the same state is no change, but it refreshes
        // the last answer (the phone is still here), so the hold counts from it.
        let last = Duration::from_secs(30);
        assert!(tr.observe(&[neigh(69, PHONE, true)], t0 + last).is_empty());
        // Nine minutes after that last answer: still present (the 10-minute hold).
        assert!(tr.tick(t0 + last + Duration::from_secs(9 * 60)).is_empty());
        assert_eq!(tr.present(&id), Some(true));
        // Past ten minutes without an answer: gone.
        let gone = tr.tick(t0 + last + Duration::from_secs(10 * 60 + 1));
        assert_eq!(
            gone,
            vec![Change {
                id: id.clone(),
                present: false
            }]
        );
        // An arrival heard by the listener brings it back within a second.
        let back = tr.arrival(&PHONE, Some(ip(70)), t0 + Duration::from_secs(12 * 60));
        assert_eq!(back, Some(Change { id, present: true }));
    }

    #[test]
    fn an_unanswered_entry_does_not_count_and_a_return_cancels_leaving() {
        let t0 = Instant::now();
        let mut tr = Tracker::new(10);
        let id = tr.track(PHONE, vec![], t0).unwrap().to_owned();
        // An INCOMPLETE/FAILED entry (no answer) does not make it present.
        assert!(tr.observe(&[neigh(69, PHONE, false)], t0).is_empty());
        assert_eq!(tr.present(&id), None);
        // It answers, then is silent for 9 minutes, then answers again:
        // leaving never fires.
        assert_eq!(tr.observe(&[neigh(69, PHONE, true)], t0).len(), 1);
        assert!(tr.tick(t0 + Duration::from_secs(9 * 60)).is_empty());
        assert!(
            tr.observe(&[neigh(69, PHONE, true)], t0 + Duration::from_secs(9 * 60 + 30))
                .is_empty()
        );
        // Ten minutes after the first answer but only 30 s after the last: still here.
        assert!(tr.tick(t0 + Duration::from_secs(10 * 60 + 1)).is_empty());
        assert_eq!(tr.present(&id), Some(true));
    }

    #[test]
    fn the_limit_holds_and_a_phone_is_untracked() {
        let mut tr = Tracker::new(10);
        for i in 0..MAX_PHONES {
            let mut mac = PHONE;
            mac[5] = i as u8;
            assert!(tr.track(mac, vec![], Instant::now()).is_some());
        }
        assert_eq!(tr.len(), MAX_PHONES);
        // One more is refused.
        assert!(tr.track(OTHER, vec![], Instant::now()).is_none());
        // The same MAC twice is refused.
        assert!(tr.track(PHONE, vec![], Instant::now()).is_none());
        assert!(tr.untrack("phone_a66212345600"));
        assert_eq!(tr.len(), MAX_PHONES - 1);
        assert!(!tr.untrack("phone_a66212345600"));
    }

    #[test]
    fn the_gone_delay_is_clamped() {
        // Below the floor and above the ceiling are pulled into range.
        let t0 = Instant::now();
        let mut fast = Tracker::new(0);
        let id = fast.track(PHONE, vec![], t0).unwrap().to_owned();
        fast.observe(&[neigh(69, PHONE, true)], t0);
        assert!(
            fast.tick(t0 + Duration::from_secs(60)).is_empty(),
            "under 2 minutes is still present"
        );
        assert_eq!(
            fast.tick(t0 + Duration::from_secs(2 * 60 + 1)),
            vec![Change { id, present: false }]
        );
    }

    /// After a restart, a phone that is not home is away once the leave
    /// delay has passed since the module started looking, not left unknown;
    /// one that answers in that time is present, and nothing runs while
    /// nobody listens.
    #[test]
    fn after_a_restart_a_phone_not_heard_is_away_once_the_delay_has_passed() {
        let t0 = Instant::now();
        let min = |m: u64| Duration::from_secs(m * 60);
        let mut tr = Tracker::new(10);
        tr.restore("phone_a66212345601".into(), PHONE, vec![ip(69)]);
        tr.restore("phone_5ae6c5123456".into(), OTHER, vec![]);
        // Before a core listens, nothing is pending and nothing turns away.
        assert_eq!(tr.next_deadline(), None);
        assert!(tr.tick(t0 + min(60)).is_empty());
        assert!(tr.known().is_empty());
        // A core subscribes at t0: both are due 10 minutes later.
        tr.watch_from(t0);
        assert_eq!(tr.next_deadline(), Some(t0 + min(10)));
        // OTHER answers after 3 minutes: present, due 10 minutes after that.
        assert_eq!(tr.observe(&[neigh(12, OTHER, true)], t0 + min(3)).len(), 1);
        assert!(tr.tick(t0 + min(9)).is_empty());
        assert_eq!(tr.present("phone_a66212345601"), None);
        // At 10 minutes PHONE, never heard, is away (a fresh state, not unknown).
        assert_eq!(
            tr.tick(t0 + min(10)),
            vec![Change {
                id: "phone_a66212345601".into(),
                present: false
            }]
        );
        assert_eq!(tr.next_deadline(), Some(t0 + min(13)));
        assert_eq!(
            tr.known(),
            vec![
                ("phone_a66212345601".to_owned(), false),
                ("phone_5ae6c5123456".to_owned(), true)
            ]
        );
        // The core goes away at 12 minutes: no probes, so OTHER's delay stops.
        tr.stop_watching();
        assert!(tr.tick(t0 + min(30)).is_empty());
        assert_eq!(tr.present("phone_5ae6c5123456"), Some(true));
        // It comes back at 30 minutes: the delay counts from then.
        tr.watch_from(t0 + min(30));
        assert_eq!(tr.next_deadline(), Some(t0 + min(40)));
        assert!(tr.tick(t0 + min(39)).is_empty());
        assert_eq!(tr.tick(t0 + min(40)).len(), 1);
    }

    #[test]
    fn the_hold_is_the_option_clamped_to_2_to_30_minutes() {
        assert_eq!(Tracker::new(10).hold(), Duration::from_secs(600));
        assert_eq!(Tracker::new(15).hold(), Duration::from_secs(900));
        assert_eq!(Tracker::new(0).hold(), Duration::from_secs(2 * 60));
        assert_eq!(Tracker::new(99).hold(), Duration::from_secs(30 * 60));
    }

    #[test]
    fn candidates_leave_out_followed_phones_and_mark_the_one_that_joined() {
        let t0 = Instant::now();
        let mut tr = Tracker::new(10);
        tr.track(OTHER, vec![], t0);
        let mut seen = Seen::default();
        seen.observe(&[neigh(69, PHONE, true), neigh(12, OTHER, true)], t0);
        // The followed OTHER is left out; PHONE is offered.
        let list = seen.candidates(&tr, t0);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].mac, PHONE);
        assert!(list[0].private);
        assert!(!list[0].just_joined);
        // A device heard by an ordinary ARP (a router asking) is seen, not
        // marked.
        let router: Mac = [0x70, 0xc9, 0x12, 0x12, 0x34, 0x56];
        seen.heard(router, ip(1), t0 + Duration::from_secs(1));
        let list = seen.candidates(&tr, t0 + Duration::from_secs(1));
        assert!(list.iter().any(|c| c.mac == router));
        assert!(list.iter().all(|c| !c.just_joined));
        // A phone heard joining is marked and comes first.
        let third: Mac = [0x9e, 0, 0, 0, 0, 0x22];
        seen.observe(&[neigh(84, third, true)], t0 + Duration::from_secs(1));
        seen.joined(third, ip(84), t0 + Duration::from_secs(2));
        let list = seen.candidates(&tr, t0 + Duration::from_secs(3));
        assert_eq!(list[0].mac, third);
        assert!(list[0].just_joined);
        // After a while it is forgotten.
        seen.observe(&[], t0 + Duration::from_secs(6 * 60));
        assert!(seen.candidates(&tr, t0 + Duration::from_secs(6 * 60)).is_empty());
    }
}
