//! The fair turn of a shared network in a building (docs/contracts/api.md,
//! "Limits of a building"): commands to the devices of one module's network
//! go out at most 10 a second, in bursts of up to 40; past that they wait in
//! a queue of at most 64 for the network, and the homes that wait are served
//! one after another (round robin), so that a scene switching 50 lamps in one
//! flat delays that flat's commands and not its neighbour's. A queue that is
//! full refuses what is new with `429 limit_reached` (`network_commands`).
//!
//! A household has none of it: its commands go out as they come. The timer
//! that hands out the waiting turns runs only while a command waits, and
//! wakes exactly when the next turn is due.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::now_ms;
use tokio::sync::oneshot;

use crate::api::ApiError;
use crate::core::{Core, lock};

/// Commands a network takes a second.
pub const PER_SECOND: i64 = 10;
/// Commands a network takes at once after a quiet while.
pub const BURST: u32 = 40;
/// Commands waiting for one network, every home's together.
pub const QUEUE: usize = 64;
/// One turn's time.
const STEP_MS: i64 = 1000 / PER_SECOND;

/// A network: its module and its id.
type Key = (String, String);

/// What a command is told when it asks for its turn.
pub enum Turn {
    /// It goes now.
    Go,
    /// It waits; `true` when the timer must be started.
    Wait(oneshot::Receiver<()>, bool),
    /// The queue is full.
    Full,
}

#[derive(Default)]
struct Net {
    tokens: u32,
    /// When `tokens` was last counted.
    at: i64,
    /// The commands waiting, by home.
    queues: BTreeMap<String, VecDeque<oneshot::Sender<()>>>,
    waiting: usize,
    /// The home served last.
    last: Option<String>,
    /// Whether the timer runs.
    timer: bool,
}

impl Net {
    fn refill(&mut self, now: i64) {
        let add = (now - self.at).max(0) / STEP_MS;
        if add > 0 {
            self.tokens = (self.tokens as i64 + add).min(BURST as i64) as u32;
            self.at += add * STEP_MS;
        }
        if self.tokens >= BURST {
            self.at = now;
        }
    }

    /// The next home with a command waiting, after the one served last.
    fn next_home(&self) -> Option<String> {
        let waiting = |h: &&String| self.queues.get(*h).is_some_and(|q| !q.is_empty());
        let after = self.last.as_ref().and_then(|l| {
            self.queues
                .range::<String, _>((std::ops::Bound::Excluded(l), std::ops::Bound::Unbounded))
                .map(|(h, _)| h)
                .find(waiting)
        });
        after.or_else(|| self.queues.keys().find(waiting)).cloned()
    }
}

/// Every network's turns.
#[derive(Default)]
pub struct Turns {
    nets: HashMap<Key, Net>,
}

impl Turns {
    /// A command of `home` asks for its turn on a network at `now`.
    pub fn ask(&mut self, module: &str, network: &str, home: &str, now: i64) -> Turn {
        let net = self
            .nets
            .entry((module.to_owned(), network.to_owned()))
            .or_insert_with(|| Net {
                tokens: BURST,
                at: now,
                ..Default::default()
            });
        net.refill(now);
        if net.waiting == 0 && net.tokens > 0 {
            net.tokens -= 1;
            return Turn::Go;
        }
        if net.waiting >= QUEUE {
            return Turn::Full;
        }
        let (tx, rx) = oneshot::channel();
        net.queues.entry(home.to_owned()).or_default().push_back(tx);
        net.waiting += 1;
        let start = !net.timer;
        net.timer = true;
        Turn::Wait(rx, start)
    }

    /// Hands out the turns due at `now`, home by home in turn; answers when
    /// to look again, or `None` once nothing waits (the timer then ends).
    pub fn release(&mut self, module: &str, network: &str, now: i64) -> Option<i64> {
        let key = (module.to_owned(), network.to_owned());
        let net = self.nets.get_mut(&key)?;
        net.refill(now);
        while net.tokens > 0 && net.waiting > 0 {
            let Some(home) = net.next_home() else { break };
            let Some(tx) = net.queues.get_mut(&home).and_then(VecDeque::pop_front) else {
                break;
            };
            net.waiting -= 1;
            // One that stopped waiting takes no turn.
            if tx.send(()).is_ok() {
                net.tokens -= 1;
            }
            net.last = Some(home);
        }
        net.queues.retain(|_, q| !q.is_empty());
        if net.waiting > 0 {
            return Some(net.at + STEP_MS);
        }
        net.timer = false;
        if net.tokens >= BURST {
            self.nets.remove(&key);
        }
        None
    }
}

/// The answer to a command whose network's queue is full.
pub fn busy() -> ApiError {
    let mut e = ApiError::new(
        StatusCode::TOO_MANY_REQUESTS,
        "limit_reached",
        "this network is busy with the building's commands; try again in a moment",
    );
    e.limit = Some(crate::api::Limit::NetworkCommands);
    e.retry_after_s = Some(1);
    e
}

/// Waits for a command's turn on a network: at once when the network has
/// room, after the commands before it otherwise.
pub async fn take(core: &Arc<Core>, module: &str, network: &str, home: &str) -> Result<(), ApiError> {
    let turn = lock(&core.turns).ask(module, network, home, now_ms());
    match turn {
        Turn::Go => Ok(()),
        Turn::Full => Err(busy()),
        Turn::Wait(rx, start) => {
            if start {
                let (core2, m2, n2) = (core.clone(), module.to_owned(), network.to_owned());
                tokio::spawn(async move { timer(core2, m2, n2).await });
            }
            rx.await.map_err(|_| busy())
        }
    }
}

/// Hands out a network's turns while commands wait, waking exactly when the
/// next one is due.
async fn timer(core: Arc<Core>, module: String, network: String) {
    loop {
        let next = lock(&core.turns).release(&module, &network, now_ms());
        let Some(at) = next else { return };
        let wait = (at - now_ms()).max(1) as u64;
        tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waits(t: Turn) -> oneshot::Receiver<()> {
        match t {
            Turn::Wait(rx, _) => rx,
            _ => panic!("it should wait"),
        }
    }

    #[test]
    fn a_burst_then_ten_a_second() {
        let mut t = Turns::default();
        for _ in 0..BURST {
            assert!(matches!(t.ask("zigbee", "n1", "p_flat_1", 0), Turn::Go));
        }
        let mut rx = waits(t.ask("zigbee", "n1", "p_flat_1", 0));
        // Another network is not held up.
        assert!(matches!(t.ask("zigbee", "n2", "p_flat_1", 0), Turn::Go));
        assert_eq!(t.release("zigbee", "n1", 50), Some(STEP_MS));
        assert!(rx.try_recv().is_err());
        assert_eq!(t.release("zigbee", "n1", STEP_MS), None);
        assert!(rx.try_recv().is_ok());
    }

    #[test]
    fn the_homes_are_served_in_turn_and_the_queue_is_bounded() {
        let mut t = Turns::default();
        for _ in 0..BURST {
            assert!(matches!(t.ask("zigbee", "n1", "p_flat_1", 0), Turn::Go));
        }
        // A scene of fifty lamps in flat 1, then one command of flat 2.
        let mut flat1: Vec<_> = (0..50)
            .map(|_| waits(t.ask("zigbee", "n1", "p_flat_1", 0)))
            .collect();
        let mut flat2 = waits(t.ask("zigbee", "n1", "p_flat_2", 0));
        let _flat3: Vec<_> = (0..13)
            .map(|_| waits(t.ask("zigbee", "n1", "p_flat_3", 0)))
            .collect();
        assert!(matches!(t.ask("zigbee", "n1", "p_flat_2", 0), Turn::Full));
        // Two turns: flat 1's first, then flat 2's at once, not after the scene.
        t.release("zigbee", "n1", 2 * STEP_MS);
        assert!(flat1[0].try_recv().is_ok());
        assert!(flat2.try_recv().is_ok());
        assert!(flat1[1].try_recv().is_err());
    }

    #[test]
    fn a_command_that_stopped_waiting_takes_no_turn() {
        let mut t = Turns::default();
        for _ in 0..BURST {
            let _ = t.ask("zigbee", "n1", "p_flat_1", 0);
        }
        drop(waits(t.ask("zigbee", "n1", "p_flat_1", 0)));
        let mut rx = waits(t.ask("zigbee", "n1", "p_flat_2", 0));
        t.release("zigbee", "n1", STEP_MS);
        assert!(rx.try_recv().is_ok());
    }
}
